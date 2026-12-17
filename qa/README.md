# `qa/` — manually-invoked real-machine fixtures

Scenarios here boot a **real `aleph-server`** against a **deterministic mock
provider** and drive it through a real surface. They are not part of
`cargo test` and must never be: they take minutes, they bind ports, and they
are timing-shaped. Run them by hand when a round's claim is about *runtime*
behaviour that a unit test can only assert about a pure function.

### A2A inbound requests / A2A 入站请求

Use the [A2A runner](a2a/README.md) to check the official Python SDK or test the Gateway with a prebuilt `aleph-server`. / 使用 [A2A 脚本](a2a/README.md) 检查官方 Python SDK，或用已编译的 `aleph-server` 测试 Gateway。

### Cold Gateway restart and native session deletion / Gateway 冷启动后的原生会话删除

Run the [native NSH regression](nsh_s2_shell/README.md#native-restart-regression) on a logged-in macOS desktop. It restarts real Gateways and drives two Desktop IPC windows. A rename must update the other window's open Sessions list or Subagents group in place. A deletion after a separate cold restart must clear the other window's open chat and show the deletion notice. All three scenarios run against the file and SQLite stores. / 文件和 SQLite 后端都通过两个原生 NSH 窗口验证会话列表改名、子智能体分组改名和重启后直接删除。

### Native desktop browser workspace / 原生桌面浏览工作区

`nsh_desktop_browser.py` 启动独立 Gateway 和回环 HTTP fixture，通过真实 Desktop IPC 验证两页隔离、Obscura 首帧、Chromium 交接、旧代输入拒绝和点击导航。提供 NSH Shell 时可走 macOS 原生窗口或 Linux GTK，`--packaged` 从解包目录启动发行版 Core 与 Browser Provider。 / The probe launches an isolated Gateway and loopback fixture. It verifies two-tab isolation, Obscura first frames, Chromium handoff, stale input rejection, and click navigation over Desktop IPC. An optional shell drives a native macOS or GTK window. With `--packaged` it starts Core and its Browser Provider from the unpacked release.

```sh
python3 qa/nsh_desktop_browser.py "$ALEPH_SERVER" "$ALEPH_QA_OBSCURA" target/native-browser-qa --samples 5
swiftc qa/nsh_s2_shell/winlist.swift -o target/browser-winlist
swiftc qa/nsh_s3_chat/native-view.swift -o target/browser-native-view
python3 qa/nsh_desktop_browser.py "$ALEPH_SERVER" "$ALEPH_QA_OBSCURA" target/native-browser-window-qa \
  --shell "$ALEPH_NSH_SHELL" --winlist target/browser-winlist --native-view target/browser-native-view
```

macOS 窗口阶段需要登录中的桌面、屏幕录制和辅助功能权限。Linux 窗口阶段使用独立 Xvfb、D-Bus 和已启动的 Openbox，使用可导入 `pyatspi` 的 Python，并安装 `xdotool`、`wmctrl` 与 `scrot`。对解包发行版传入同目录的 `aleph-server` 和 `Aleph`，并将安装目录放在当前用户私有的可信路径下。输出记录采样和监听关闭、Core 进程退出两个时间点。 / The macOS window phase needs a logged-in desktop, screen recording and accessibility permissions. The Linux phase uses a dedicated Xvfb and D-Bus with Openbox, Python with `pyatspi`, `xdotool`, `wmctrl`, and `scrot`. Pass the unpacked `aleph-server` and `Aleph` from the same private, trusted installation. The probe records samples, listener closure and Core exit separately.

实测数据与包身份见双语验证回执。 / The bilingual receipt records measurements and package identities. [验证回执 / Evidence receipt](../docs/superpowers/runs/2026-12-04-native-browser-workspace-evidence.md)

### Skills provider lifecycle and memory / 技能提供者生命周期与内存

Run the Linux fixture with Python 3 and `websockets` installed. It stages the provided binaries and creates private profiles, project roots and a local model endpoint. Choose an output directory whose ancestors satisfy the companion installation trust checks, such as a private directory under the user's cache. / 在安装了 `websockets` 的 Linux Python 3 环境运行。夹具会暂存指定二进制，并创建隔离的配置、项目根目录和本地模型端点。输出目录及其祖先目录须通过伴随程序的安装信任校验，例如用户缓存下的私有目录。

```bash
python3 qa/skills/provider_lifecycle.py \
  --branch /path/to/branch/aleph-server \
  --companion /path/to/aleph-skills-provider \
  --base /path/to/base/aleph-server \
  --repeats 3 --skills 120 --output /path/to/new-output-directory
```

Omit `--base` and use `--repeats 1` for the branch lifecycle check alone. With `--base`, build both versions with the same profile and flags. The fixture alternates trial order and reports JSON lines with first-request latency, Gateway and process-tree PSS, and anonymous and file-backed PSS. It drives a separate branch lifecycle run after the paired samples. Add `--after-runtime-probes` to take the paired cold samples after the startup runtime probes finish and before the first Skills request. / 仅验证分支生命周期时，省略 `--base` 并使用 `--repeats 1`。做配对对照时，两份二进制使用相同的构建配置和参数。夹具交替安排运行顺序，以逐行 JSON 输出首轮延迟、Gateway 与进程树 PSS，以及匿名和文件映射 PSS。配对采样后另跑一次分支生命周期验证。使用 `--after-runtime-probes` 可在启动探测结束且尚未发出首个 Skills 请求时采集配对冷态数据。

[Fixture](skills/provider_lifecycle.py) · [Skills Capability](../docs/reference/SKILLS_CAPABILITY.md)

### MCP Provider lifecycle and memory / MCP Provider 生命周期与内存

The Linux runner uses an isolated Gateway home, a real stdio MCP fixture, and a loopback model endpoint. It verifies lazy startup, first-turn discovery, inbound `/mcp` notifications, stop and crash recovery, and persistent disablement. Supply two equivalent release Gateway builds to compare configured startup, active, and stopped process-tree PSS. / Linux runner 使用隔离的 Gateway 主目录、真实 stdio MCP 夹具和回环模型端点，验证按需启动、首轮发现、入站 `/mcp` 通知、停止与崩溃恢复，以及持久禁用。传入使用相同构建参数的两份 Gateway release 产物，可比较相同配置下的启动、活跃和停止阶段的进程树 PSS。

[Fixture and prerequisites](mcp_provider/README.md) · [MCP Capability](../docs/reference/MCP_CAPABILITY.md)

### Other fixtures / 其他夹具

## Sandbox Provider QA / Sandbox Provider 验证

使用与平台匹配的已安装服务和 Provider，选用符合运行时制品校验的目录。在 Windows，
独立安装器回退夹具用本地发布样本检查摘要错误和选择器。Gateway 夹具使用相同的本地模型
和配置测量基线与候选的启动时间和 Core 工作集，同时验证查询与冷态配置切换。

Use an installed server and provider for the host platform in a directory that
passes the runtime trust checks. The Windows rollback fixture uses local
release assets. The Gateway fixture uses the same local model and configuration
for both binaries, checks passive discovery and cold configuration changes, and
records readiness time and Core RSS.

```bash
python qa/sandbox/release_lifecycle.py --server <installed-server> --receipt target/sandbox-release.json
python qa/sandbox/gateway_startup.py --baseline <baseline-server> --candidate <candidate-server> \
  --work-root target/sandbox-gateway --receipt target/sandbox-gateway.json
python qa/sandbox/node_lifecycle.py --server <installed-server> --receipt target/sandbox-node.json
python qa/sandbox/gateway_execution.py --server <installed-server> --work-root <trusted-windows-qa-directory> --receipt target/sandbox-gateway-execution.json
python qa/sandbox/windows_release_rollback.py --work-root <trusted-windows-qa-directory>
```

By default, `release_lifecycle.py` checks the installed digest, passive summary
and process absence. Add `--native` to exercise command execution and cleanup.
Add `--crash-core` with `--native` to terminate the fixture Core and observe its
provider exit. On Windows, `--crash-provider` checks that Core reports a failed
command and observes Job cleanup after terminating the fixture provider. The
Node fixture uses a loopback center to run its ordinary `bash` tool and records
output, disabled denial, and the process lifetime. The Gateway execution fixture
uses a loopback model, records actual `bash` results, verifies that incompatible
metadata preserves the incumbent PID, then checks compatible replacement, live
disable, and return to the installed `bundled` selection. Pass
`--incompatible-provider` with a fixture executable built for a different wire
version to exercise handshake rejection against an otherwise valid manifest.
For managed browser coverage, use the `open` and `reap` scenarios below.

Linux 固定 JSONL 路径可运行 `fixed_jsonl_real_workspace_process`。将测试二进制放在已校验的安装目录，与该安装的 `aleph-providers` 并列。在已委托的 cgroup v2 supervisor 子组中执行测试。 / Run `fixed_jsonl_real_workspace_process` on a Linux host with the fixed system executables and a delegated cgroup v2 supervisor subgroup. Build the Core test executable with `cargo test -p alephcore --lib --no-run`, place it alongside `aleph-providers` in the trusted installation, then run `<core-test-executable> fixed_jsonl_real_workspace_process --ignored`. The fixture checks EOF, stop, timeout, and shutdown through the installed provider. [Linux native fixture](../src/sandbox/fixed_jsonl_provider_tests.rs)

单独验证 Provider 时，在未委托的普通 SSH 会话中运行以下两次探针。第一轮应拒绝启动，第二轮在 systemd 临时委托组中检查同一 jq 进程的逐条输出、EOF、退出和回收。需要系统 jq、bubblewrap 和可委托的 cgroup v2。保留输出目录用于核对回执。此探针不经过 Core 审批。

To test the Provider directly, run both probes from an ordinary SSH session without delegation. The first expects refusal. The second checks the live jq replies before EOF, exit and cleanup inside a transient delegated scope. Use system jq, bubblewrap and cgroup v2 delegation. The output directory retains receipts. This check does not exercise Core approval.

```bash
root=$(mktemp -d "$HOME/aleph-jq.XXXXXXXX")
mkdir "$root/tmp"
install -m 700 "${CARGO_TARGET_DIR:-target}/debug/aleph-sandbox-provider" "$root/"
probe="$PWD/qa/sandbox/fixed_jsonl_linux.py"
timeout 25s python3 -B "$probe" "$root" "$root/result" ssh
systemd-run --user --wait --pipe --collect -p Delegate=yes -p DelegateSubgroup=supervisor \
  -p RuntimeMaxSec=35s --working-directory="$root" /usr/bin/python3 -B "$probe" "$root" "$root/result" delegated
```

验证配对审批至 jq 的完整调用时，使用同一版本的服务端、已安装的沙箱 Provider 和 Core 测试二进制。运行 `bash qa/sandbox/paired_jsonl_linux.sh STAGED_SERVER CORE_TEST_BINARY`。脚本将测试程序临时复制到服务端旁边，以便按当前可执行文件目录发现 Provider。测试结束后自动清理，未运行指定用例也会失败。

For the paired approval path through jq, use the same revision of the server, installed sandbox provider and Core test binary. Run the command above in a private staging directory with systemd user delegation. The runner places a temporary test executable beside the server for provider discovery, removes it on exit and requires one named pass.

逐平台结果见验收记录。 / The validation record lists results by platform.
[验收记录 / Validation record](../docs/superpowers/runs/2026-12-02-sandbox-provider-validation.md)

## Runtime fixtures / 运行夹具

```bash
./qa/busy_input/run.sh burst-drain   # §4.8 Round-9 wake edge, RPC face
./qa/busy_input/run.sh interrupt     # §4.8 Round-8 ①, channel inbound
./qa/busy_input/run.sh queue         # channel inbound, nothing cancelled
./qa/busy_input/run.sh steer         # channel inbound folded into the running run;
                                     # every steered text reaches a later provider request
KEEP=1 ./qa/busy_input/run.sh queue  # keep the scratch dir for post-mortem

./qa/plan_handoff/run.sh handoff     # exec_tier plan refuses -> request_approval -> approved -> same run writes
./qa/plan_handoff/run.sh deny        # a rejected plan leaves plan mode engaged
./qa/plan_handoff/run.sh floor       # explicit `allow` config still loses to plan mode
                                     # (every stage also checks chat.send refuses `plan_phase`)

./qa/thread_continuity/run.sh reopen      # F1: knobs, model pin and token usage survive a restart
./qa/thread_continuity/run.sh checklist   # F2: unchecked items veto the finish; list survives a restart
./qa/thread_continuity/run.sh two_clients # F8: two sockets, one thread, nothing lost or clobbered
./qa/thread_continuity/run.sh fork        # F7: fork siblings share a prefix; isolated sees no parent

./qa/human_gate/run.sh ask           # F4: ask_user answered through clarification.resolve
./qa/human_gate/run.sh text          # F4: answered one question at a time over a channel
./qa/human_gate/run.sh unattended    # F4: a cron run with nobody to ask fails at once
./qa/human_gate/run.sh stale         # F4: an answer to a finished question is reported stale

./qa/browser_managed/run.sh open     # managed driver actually reaches a browser
./qa/browser_managed/run.sh ambient  # a planted cwd cli.config.json is ignored
./qa/browser_managed/run.sh headed   # headless=false really launches headed
./qa/browser_managed/run.sh tools    # every remaining browser verb, asserted by EFFECT
./qa/browser_managed/run.sh frames   # a genuinely cross-origin iframe (second port)
./qa/browser_managed/run.sh reap     # the idle reaper really closes a session (~3 min)
./qa/browser_managed/run.sh pdf      # pdf_generate's browser engine, CLI off PATH
./qa/browser_managed/run.sh existing # the OTHER driver (Chrome DevTools MCP)
./qa/browser_managed/run.sh exec-offload # browser_exec's spill, inside a real turn
./qa/browser_managed/run.sh attach   # Aleph starts Chrome; playwright-cli joins over CDP
                                   # (round-1 B3 landed the tab-identity registry in
                                   # core; 2026-09-26 this fixture asserts the identity
                                   # half — same tab id, same url across the re-attach.
                                   # The ACTIVE-verdict half is measured NOT preserved
                                   # on this driver and stays booked — see the Known-gap
                                   # section below)
                                     # (unix only: pgrep)
ALEPH_QA_DRIVER=cdp ./qa/browser_managed/run.sh tools   # the same verbs over Aleph's own CDP client
                                     # runnable under cdp: open tools frames exec-offload
python3 qa/browser_provider/measure_linux.py --server "$ALEPH_SERVER" --chrome "$ALEPH_QA_CHROME" --provider
                                     # managed lifecycle, passive discovery, Gateway/browser PSS
python3 qa/browser_provider/verify_nsh_linux.py "$UNPACKED_ALEPH" --chrome "$ALEPH_QA_CHROME"
                                     # active Linux desktop, free Local port 18790, unpacked NSH bundle

./qa/browser_dual/run.sh provision # the ledger installs obscura from the REAL release
                                   # (needs the network — see below); then the asset
                                   # mirror is pointed at a dead host and the CHECKSUM
                                   # host is shown not to follow it
./qa/browser_dual/run.sh open      # the readiness gate on BOTH engines: /json/version AND
                                   # a navigate; obscura's argv and port owner checked out
                                   # of band, chromium's --use-mock-keychain asserted
                                   # (unix only: lsof, pgrep; needs ALEPH_QA_CHROME)
./qa/browser_dual/run.sh snapshot  # engine=obscura header; the elements obscura can see
                                   # get refs, display:none and opacity:0 do not
./qa/browser_dual/run.sh click     # by ref AND by coordinates, each changing the URL;
                                   # a stale ref is refused by DESIGN on both of the two
                                   # routes a page can go stale by — the document changed,
                                   # and the node left the document
./qa/browser_dual/run.sh stall     # a spinning page yields a "did not answer" refusal
                                   # under a 2 s cdp_command_timeout_secs, and the
                                   # engine survives and recovers
./qa/browser_dual/run.sh reap      # kill -9 the server: BOTH engines' orphans are swept
                                   # and a prefix-neighbour that a RECORD points at
                                   # is not (needs ALEPH_QA_CHROME)
./qa/browser_dual/run.sh caps      # the capability table, probed against the real binary
                                   # (round-1's two rows — ref_precheck / effect_probe —
                                   # probed since 2026-09-26: ref_precheck at the gateway
                                   # layer (stale-ref refusal + recovery trailer),
                                   # effect_probe by three raw-CDP premises; obscura's
                                   # effect_probe measured Unsupported on v0.2.2 — the
                                   # read-back cannot survive a self-navigating click,
                                   # Supported since 2026-11-25 (v0.2.7): the probe's
                                   # document nonce detects that navigation;
                                   # round-2/C1's network_interception probed since
                                   # 2026-09-27 by the Fetch handshake link by link —
                                   # enable, the pause ARRIVING and actually HOLDING
                                   # (about:blank must still be the document), the page
                                   # receiving the mock body — and measured Unsupported
                                   # on v0.2.2: navigation pauses are advisory, so the
                                   # real page completes unanswered; Supported since
                                   # 2026-11-25 (v0.2.7), re-probed by EFFECT on a
                                   # subresource fetch() both raw and through
                                   # browser_network{mock_add} (pauses on the page's
                                   # other session reach Aleph by frameId). The tool
                                   # face also verifies a same-origin iframe's own
                                   # fetch() and a top-level navigation whose final
                                   # DOM renders the mock document;
                                   # round-2/C2's screencast probed since 2026-09-30
                                   # under the C1-tightened criterion (arrival alone is
                                   # not usability): >=3 frames, EVERY one base64-
                                   # decodable AND JPEG-magic'd (FFD8), acked after the
                                   # check, and stopScreencast actually stops (frames
                                   # in flight during the stop round-trip are not
                                   # counted — the engine sent them before processing
                                   # stop) — measured Supported on v0.2.2;
                                   # round-2/C3's error_events probed since 2026-10-01:
                                   # an ASYNC throw whose callback is proven to have
                                   # run (a window flag set before the throw), the
                                   # Runtime.exceptionThrown event must arrive naming
                                   # the probe marker — measured Unsupported on v0.2.2
                                   # (the event NEVER arrives, the second silent-miss
                                   # of its kind after Page.javascriptDialogOpening);
                                   # the tool face ([error] in the console ring) is
                                   # asserted only when the engine half delivers);
                                   # 2026-11-25 re-run on v0.2.7 (the tag is read
                                   # from src/runtimes/specs.rs, never spelled here):
                                   # js_dialogs and drag now probed BY EFFECT —
                                   # dialogs still Unsupported (only beforeunload
                                   # emits javascriptDialogOpening), drag Supported
                                   # (browser_drag's six mouse events: press on the
                                   # source, mouseup on the target, NO HTML5 drop);
                                   # network_interception, error_events, file_upload
                                   # unchanged; screenshot pixels vs box model vs
                                   # client rect logged for one absolute box (agree)
./qa/browser_dual/run.sh escape    # the host this branch is BUILT for: no playwright-cli
                                   # anywhere (PATH scrubbed, fnm env unset, scratch
                                   # ledger). obscura still opens AND so does a Chrome
                                   # (needs ALEPH_QA_CHROME). RUN IT TWICE:
ESCAPE_ROUTE=system ./qa/browser_dual/run.sh escape   # route 2 — no pin, discovery,
                                   # i.e. the configuration a user actually gets
./qa/browser_dual/run.sh switch    # a cookie set on obscura is READABLE ON CHROMIUM after
                                   # browser_session{action:"switch_engine"}, the tab is
                                   # back on its URL, the obscura process is GONE, the
                                   # surviving chromium still has an orphan-reap record of
                                   # its own — and (spec F2) the two engines' addressable
                                   # refs on the SAME page differ by exactly the pinned,
                                   # dated gap and nothing else (needs ALEPH_QA_CHROME)

./qa/file_search/run.sh floor   # deny_read_globs from a CONFIG FILE binds grep/find,
                                # and no_ignore=true does not lift it
./qa/file_search/run.sh page    # the window reports the whole; pages are disjoint
./qa/file_search/run.sh reach   # a real turn's grep output reaches the model
./qa/file_search/run.sh steer   # shell `grep -r` is steered to the builtin; a
                                # bounded `grep` and `rg` are not. Every arm
                                # proves it searched before it claims it was
                                # not steered — `rg` is absent on some machines
                                # and the driver reports SKIP, not PASS.

./qa/web_search/run.sh reach    # `recency:"week"` from the tool face arrives as
                                # time_range=week in the backend's query string
./qa/web_search/run.sh order    # a backend that can carry the asked-for dimension
                                # is asked first — with a control arm that asks
                                # for nothing, so a green is not "exa always fails"
./qa/web_search/run.sh degrade  # a dimension no configured backend can express is
                                # reported in the answer's notes, not dropped
./qa/web_search/run.sh empty    # a zero-result answer does not end the chain
./qa/web_search/run.sh fanout   # naming two backends asks both and merges the two
                                # answers; its fallback chain is deliberately empty
                                # so failover could not produce the same green
./qa/web_search/run.sh demote   # a backend that failed on the previous search is
                                # not asked again on the next one. Asserted on the
                                # dead backend's request count, not on the answer:
                                # ask-and-fail-over and don't-ask read identically

./qa/generation_timeout/run.sh cap        # a configured `timeout_seconds` really cuts a real
                                          # HTTP request, asserted on the PROVIDER's connection
                                          # (the mock records that the server hung up, and when)
                                          # rather than on the tool's error string, which four
                                          # unrelated failures produce identically
./qa/generation_timeout/run.sh auto       # "unset" lets the request outlive an 8s window —
                                          # the negative arm, asserted on a request STILL OPEN,
                                          # not on an absent log line. It falsifies "unset
                                          # collapsed into a short cap"; it does NOT separate
                                          # 120s from the provider's own default (that would
                                          # cost two minutes for one bit, and the `None` arm of
                                          # `WithRequestTimeout` carries it in-process)
./qa/generation_timeout/run.sh deploy     # `~/.aleph/defaults.toml`'s generation timeout still
                                          # reaches the client after the round MOVED that
                                          # override out of `#[serde(default = …)]`. Nothing
                                          # else in the suite watches that wire
./qa/generation_timeout/run.sh precedence # an explicit provider timeout outranks the deployment
                                          # override — without it, `deploy` green is also
                                          # consistent with "the override always wins"
./qa/generation_timeout/run.sh panel      # boot + hold: the Auto checkbox in a real browser.
                                          # `just panel-tsx-web` proves the NSH package builds; only
                                          # this shows the checked box omits the field from the
                                          # payload and the key leaves config.toml
#   DRIVEN 2026-09-06 (chrome-devtools MCP, all four steps): cold boot renders `超时: 自动` with
#   the box checked and the slider disabled (its DOM value 60 is `unwrap_or(60)`'s parking spot,
#   NOT a saved value — read the label, not the slider). Unchecking enables it; 180 + Save put
#   `"timeout_seconds":180` on the wire and `timeout_seconds = 180` in config.toml. Re-checking
#   Auto + Save sent a frame with NO `timeout_seconds` key at all (tap on
#   `WebSocket.prototype.send`, installed via initScript before the app connects) and the key
#   VANISHED from config.toml — not 0, not the old number. Reload comes back Auto, with the
#   slider parked at 60 rather than the value just set (no key in config ⇒ `unwrap_or(60)`).
#   A second pass carried the chain past config.toml to the SOCKET, both directions: saving the
#   slider minimum (10s) then firing one `tools.invoke` produced THREE aborts at 10014/10001/
#   10016 ms; re-checking Auto and firing the same call left it uncut — the mock held it the full
#   60s and answered (`aborted:false, held_ms:60020`). All four boundaries between "the number a
#   human dragged" and "what happened on the wire" are covered, with a measurement on each side.
#   Gotcha for whoever drives this next: the page has THREE `input[type=range]` and TWO buttons
#   reading 保存更改. Selecting either by text silently hits the wrong one (the first 保存更改
#   belongs to 生成设置 and sends `generation_config.update`). Pick the button by nearest common
#   ancestor with the timeout slider (depth 3, vs 7 for the settings one).
#   MEASURED 2026-09-06 (12/12 assertions green, four phases, on a binary built from the tree
#   it measured): `timeout_seconds` bounds each ATTEMPT, not the call. A 2s cap produced THREE
#   aborted attempts of ~2s and a tool call that settled at ~7s, so an operator's wall-clock
#   wait is about `timeout_seconds × attempts + backoff`. `cap`/`deploy` therefore assert the
#   shape of EVERY attempt and never the retry count: the count is provider policy that may
#   change, the per-attempt bound is the contract. The Panel's seconds field does not say any of
#   this — an unfixed labelling question, not a defect in the knob.
#
#   FOUR harness lies were fixed before these greens counted, and every one of them made a
#   WORKING server look broken:
#     1. the boot precondition grepped a `tracing::info!` the default log filter never emits —
#        it now reads the unconditional `println!` count, whose absence really does mean zero;
#     2. the config carried no chat provider, so the server chose simulated mode, where
#        `tools.invoke` is a `-32099` placeholder and every phase measured the boot mode;
#     3. `kill` does not stop a native Windows child from Git Bash, so runs leaked servers that
#        the next run then contended with — cleanup now uses `taskkill //F //T`;
#     4. **the binary was not the code.** With `SKIP_BUILD=1`, six consecutive runs reported
#        `cap`/`deploy` RED — no request ever cut — against a stale `target/debug/aleph-server`.
#        Rebuilding, changing nothing else, turned all four phases green. That stale binary also
#        produced two convincing phantom "product defects" (a hot-reload watcher on the real
#        `~/.aleph`, and an unset timeout written back as `120`), neither of which reproduces on
#        a current build — 120 was the serde default this feature's own round had REMOVED, so
#        the old binary was reporting its own age. The fixture now refuses to run when any
#        source file is newer than the binary (`HARNESS_STALE_BINARY`).

./qa/announce/run.sh outlive     # a background bash job outlives its run -> a fresh run is driven
./qa/announce/run.sh collected   # the model collected it itself -> no turn is spent
./qa/announce/run.sh midrun      # the run is still alive -> absorbed as steering, ONE run

./qa/run_halt/run.sh crash    # a failed run's receipt: `failed`, and the work it did
./qa/run_halt/run.sh cap      # a capped run: the umbrella token AND the cap in `terminate_detail`
./qa/run_halt/run.sh receipt  # the same crash through real `aleph ask`, once per LC_ALL
./qa/run_halt/run.sh truncated # calls of a `max_tokens` response: none runs, each is answered
./qa/run_halt/run.sh stop     # abort during call 1 of 3: calls 2-3 are answered, never requested
./qa/run_halt/run.sh steer    # a message sent mid-call reaches the model in the same run
./qa/run_halt/run.sh overlap  # two read-only calls in one turn run concurrently

./qa/resume_boundary/run.sh claims     # ONE reduction, three faces, and they must agree: the wire
                                       # (`chat.history` → `session.last_run`, the exact field the
                                       # Panel sidebar and TUI picker render), the operator
                                       # (`aleph-server resume --json` → every `ResumeReceipt`
                                       # key), and the effect (`last_run` settles to `clean`).
                                       # Boots with resume OFF so the receipt is the ONLY pass
                                       # over the log — a boot scan that already repaired it
                                       # makes every counter read zero, which looks like the
                                       # feature working. Also prints the two uncapped reads
                                       # A10 deferred (`load_all_events`, `load_run_markers`) as
                                       # NUMBERS: a cost on record is not a cost until measured.
./qa/resume_boundary/run.sh denied     # a dangling call the approval gate DENIED must be repaired
                                       # "NOT EXECUTED", never "OUTCOME UNKNOWN" — the model must
                                       # not go looking for side effects that cannot exist. The
                                       # denial row is written by the fixture with the server
                                       # down, because that is the only half of this shape
                                       # reachable from outside: a statically denied call is
                                       # answered in the same turn (never dangling), and the
                                       # crash window between a denial and its receipt is inside
                                       # one process. Everything downstream — reduction, the
                                       # `denied` flag on the wire, the repair text, the receipt
                                       # — is the product reading its own log.
./qa/resume_boundary/run.sh rewind     # a rewind that cuts a run's tail away and leaves its
                                       # `RunStarted` behind must end with the marker tail
                                       # BALANCED. Without it the log SAYS a run is still open, and
                                       # every later boot re-classifies the session `Interrupted`,
                                       # re-runs a turn the user deleted, and does it forever —
                                       # nothing else ever closes that marker. The rewind is aimed
                                       # ONE ROW PAST the open `RunStarted` on purpose: aimed AT it,
                                       # the opening half is retired too, `open_run_after_retire`
                                       # answers `Ok(None)` and nothing is appended, and the stage
                                       # is green on a build with no balancer at all (that was the
                                       # first-round arrangement; the tail then read `never_ran` and
                                       # the receipt `no_runs`). So the stage asserts the effects the
                                       # balancer alone can produce: the `RunStarted` still live, a
                                       # `RunFinished{cancelled}` appended after it, the wire face
                                       # reading `clean` before AND after a restart, and a parsed
                                       # `aleph-server resume --json` receipt reading
                                       # `already_finished` with `scanned > 0` (parsed, not grepped:
                                       # every counter of `ResumeReceipt` is serialised
                                       # unconditionally, so grepping for one of their keys matches
                                       # any well-formed receipt). Resume is OFF:
                                       # `retire_from_and_close_run` deliberately leaves a RUNNING
                                       # session alone (its `is_running` predicate fails closed), so
                                       # a stage that let the boot scan resume first would be green
                                       # over a session it never tested. Since r3 the closer rides
                                       # the SAME store transaction as the retire (`Retire::From` +
                                       # `RunFinished{cancelled}` in one `append_batch`), so the
                                       # torn "tail gone, marker open" state cannot be produced.
./qa/resume_boundary/run.sh knobs      # the resumed run follows the SNAPSHOT its `RunStarted`
                                       # carried, not the session's current row. The crashing
                                       # turn carries an explicit per-turn directive for model
                                       # A (without one the marker records `model: None` — the
                                       # agent's CONFIGURED model is not a routing directive —
                                       # and there is no snapshot to replay); the session is
                                       # then moved to model B with the server DOWN, because no
                                       # RPC can move it (`session.update` does not exist, and
                                       # the metadata modify path refuses `model_pin` on
                                       # purpose — the legal writer is the `select_model` TOOL).
                                       # Three anti-vacuity checks come first: the marker really
                                       # snapshotted A, the row really moved to B, and the
                                       # restarted server really reads B. One model on the
                                       # provider could not tell those apart — the assertion
                                       # would pass for a build that dropped the envelope
                                       # entirely.
                                       # The stage carries the SECOND knob too, and in the
                                       # opposite direction on purpose: the crashing turn runs
                                       # at exec tier `ask`, the row is opened up to `full`
                                       # with the server down, and the resumed run's OWN
                                       # `RunStarted` envelope must still read `ask`. Snapshot
                                       # `full` over a session since pulled down to `ask` —
                                       # the arrangement that reads naturally — is green for a
                                       # build with NO ceiling at all, because the session rung
                                       # already answers `ask`. Only the loosening direction
                                       # separates `resolve_exec_tier_with_ceiling` from
                                       # `resolve_exec_tier`, and it is the direction that
                                       # costs something when it is wrong: a resume that ran
                                       # too loose executes, unattended, at a tier the operator
                                       # revoked while the daemon was down.
./qa/resume_boundary/run.sh holes      # a burst of tool calls in one turn must not lose a row
                                       # and must not bill the run twice: `chat.history`'s
                                       # server-reported total >= projectable events in
                                       # `session_events`, and the session's token total is
                                       # UNCHANGED across a restart (a heal pass that re-stamps
                                       # an already-stamped row bills the same run twice, and a
                                       # counter that grew while nobody ran anything is the only
                                       # outside evidence of it). The burst run is made to
                                       # FINISH before the kill — `dangle` returns on the first
                                       # durable dispatch, and killing there would leave dangling
                                       # calls whose resume adds a turn's usage. Two measured
                                       # bounds the stage prints rather than hides. (1) The
                                       # projector's deferrals: lines containing `projector queue
                                       # full` / `projector drain task stopped` (no level filter)
                                       # in the TRACING log files
                                       # (`$ALEPH_HOME/logs/aleph-server.log.<date>`) — 0 of each
                                       # at the default `QA_BURST=40` (83 projectable events;
                                       # re-measured 2026-09-18 at commit `efe648878`, the `holes`
                                       # phase printing the file names it counted). Until then
                                       # the driver counted those lines in `$QA_ROOT/server.log`,
                                       # the process's STDOUT, which never holds a tracing line —
                                       # so the "0 at 40 and 900" this paragraph used to claim was
                                       # a count over a file that could not contain the line, and
                                       # 900 has NOT been re-measured (a 40-call burst takes
                                       # ~205 s here; at 900 the stage is red on the compaction
                                       # precondition anyway). (2) Above the store's compaction
                                       # bound the projection is trimmed ON PURPOSE — at
                                       # `QA_BURST=900` (2026-09-03), 1803 projectable events,
                                       # history total 69, `compaction_count 34`. So the
                                       # comparison is guarded by an explicit
                                       # `compaction_count == 0` precondition: raising the burst
                                       # turns THAT red, not the row count, which would otherwise
                                       # read like data loss. Also claims that every live
                                       # AssistantRunMeta carries the run id of the RunStarted
                                       # before it — the engine→bridge run-id link (2026-09-24 §2),
                                       # which no unit test drives end to end.
./qa/resume_boundary/run.sh parked     # a call parked at the approval gate when the server dies
                                       # is answered "NEVER RAN", not "OUTCOME UNKNOWN" (§6.1 /
                                       # T11–T13): the gate writes `ToolCallParked{reason}` BEFORE
                                       # it parks, so the kill is aimed at the PARK ROW (the r2
                                       # instrument — `bash = "ask"` — waited for the dispatch
                                       # only; a kill there would be indistinguishable from an
                                       # in-flight dangle). Resume OFF, so the receipt is the only
                                       # pass. Three faces: the wire (`chat.history` →
                                       # `last_run.dangling[0].parked == "approval"`, `denied ==
                                       # false`, disposition still `interrupted`), the model (the
                                       # resumed run's next request says the call NEVER RAN, names
                                       # `operator approval` and the tool `bash`, and NO request
                                       # calls that call's outcome UNKNOWN), and the receipt
                                       # (`resumed == 1`). One WebSocket per node process — a
                                       # second one aborts Node v24 — so each phase is its own
                                       # `drive` call. Mutation (T13): moving the park write after
                                       # the requester makes the first check red and the stage
                                       # reports `instrument failure: no parked dangle`.
./qa/resume_boundary/run.sh unanswered # a crash between the seed (`UserMessage`) and
                                       # `RunStarted` leaves a session with NO marker, and the
                                       # boot must still resume that message (§5.2): the wire
                                       # face reads `unanswered` with resume OFF, the resume-ON
                                       # boot line says `resumed=1`, one `ResumeAttempted` stamp
                                       # names the message, the original text reaches the mock,
                                       # and the session settles `clean`. The window is ~30 ms
                                       # wide on this host, so memory is switched ON with the
                                       # mock as the embedding provider and `/v1/embeddings`
                                       # stalls 10 s — the only remote call inside that window.
                                       # Step 0 is an ASSERTION, not a thing to eyeball: the
                                       # stalling embeddings request must fall between the
                                       # `user_message` row and the kill, and the window must
                                       # still be open 2 s after it was first seen; otherwise
                                       # INSTRUMENT FAILURE, never a pass. The same stage carries
                                       # the §8.2(b) twin on a SECOND session: a kill inside a
                                       # `BeforeAgentStart` sleeper hook (after the engine's
                                       # `agent_tasks` row, before the seed) leaves a message no
                                       # log holds; the next boot writes ONE `SystemMessage`
                                       # ("…was lost before it was recorded…", `notified=1`),
                                       # stamps `adjudicated_at_ms`, and the boot after says
                                       # nothing (`notified=0`, still one note).
./qa/resume_boundary/run.sh ratchet    # `[resume] max_attempts = 2` counts every crash AFTER
                                       # the `ResumeAttempted` stamp (§5.1): the stamp is written
                                       # BEFORE the retrigger, so a crash inside the resumed run's
                                       # `BeforeAgentStart` hook — admitted, no `RunStarted` yet —
                                       # still moves the ratchet. Boot 1 → stamp #1, boot 2 →
                                       # stamp #2, boot 3 → `abandoned=1` with a
                                       # `RunFinished{abandoned}` closer and no third stamp,
                                       # boot 4 → nothing. On boots 1–2 the boot-scan line can
                                       # NOT print (`settle` joins the retrigger, which is inside
                                       # the hook), so the kill is aimed at the engine's own
                                       # `Agent execution started` line and the stage asserts the
                                       # line's ABSENCE for those boots. Every settled boot also
                                       # asserts `notified=0`: a resume proxy row (empty prompt)
                                       # and a seeded turn are not lost messages (T16).
./qa/resume_boundary/run.sh parallel   # `[resume] max_concurrent = 2` bounds the boot scan's
                                       # fan-out AND loses nobody to it (§8.1): three sessions
                                       # (three epochs of the main key), one parked dangle each,
                                       # one resume-ON boot. The oracle for "in flight" is the
                                       # run registry's own `gateway.metrics.run_concurrency`
                                       # (`running_sessions`, the set `chat.abort` reads), polled
                                       # every 150 ms while the mock holds each resumed run's END
                                       # for `QA_SLOW_MS` (4 s) so two of them overlap for
                                       # seconds; the max observed must be EXACTLY the cap — 1 is
                                       # the T15 mutation (or an overlap shorter than the poll:
                                       # widen `QA_SLOW_MS`, never the equality), 3 is the cap
                                       # not honoured. Then every key was seen running, the boot
                                       # line reads `scanned=3, resumed=3`, and no refusal line
                                       # was written since the boot mark.
./qa/resume_boundary/run.sh undecodable # a `session_events` row this build cannot decode (an
                                       # outer `type` from the future, forged with the server
                                       # DOWN — the store is that table's only writer while it
                                       # runs) refuses ITS session and no other (§4.5 / T14): the
                                       # clean session resumes, the bad one reads
                                       # `log_inconsistent` under `session-log-undecodable-record`
                                       # on the attach face, is left exactly as found (no stamp,
                                       # no second `RunStarted`), the coordinator logs ONE refusal
                                       # under that tag, and the doctor names the record's seq,
                                       # type and session — and not the clean one. Then the same
                                       # row marked `ignorable: true` (what a future writer would
                                       # stamp) is SKIPPED on the next boot: the session resumes
                                       # and settles clean, the row stays live (nobody ran
                                       # `fix=true`), and the doctor counts `1 ignorable row(s)
                                       # skipped` instead of naming a record.
./qa/resume_boundary/run.sh attribute  # a dangle left by an EARLIER interrupted run is not
                                       # blamed on THIS restart (§1.4 of the r2 design spec):
                                       # two dangling calls from two separate crashes in ONE
                                       # session (resume OFF between them, so the first
                                       # survives), repaired by one boot scan, must read two
                                       # different sentences — "an earlier run in this session"
                                       # and "the server restarted" — and every repair text that
                                       # reaches the model carries the five OUTCOME UNKNOWN
                                       # points. Node since r3 (the round-1 Python pair is gone).
                                       # The instrument is no longer the `ask` gate: after §6.1 a
                                       # PARKED call is answered by the fourth arm ("NOT
                                       # EXECUTED"), whose wording this stage does not assert, so
                                       # the marker (`qa-spawn`) dispatches a foreground `subagent`
                                       # whose child turn the mock holds 120 s. Each kill follows
                                       # a committed admission, and `in-flight` verifies the call
                                       # names `subagent` and has neither settlement nor park.
./qa/resume_boundary/run.sh durable-receipt # an approved PostToolUse interceptor holds delivery
                                       # after the execution owner commits a success receipt.
                                       # The driver checks the request, track, admission and
                                       # receipt in SQLite before SIGKILL. After restart, the
                                       # model sees one repair for the unavailable output and
                                       # `chat.history` exposes the same status without input.
./qa/resume_boundary/run.sh tombstone  # U5: a background `bash` job (`sleep 300`) is a real OS
                                       # process that outlives the server, and the model is told
                                       # what became of it — never handed a pretend kill. Boot 1
                                       # spawns it; the first durable write for the job is a
                                       # pidless `running` row and the pid + OS creation time
                                       # arrive on a later write (every distinct `state.json` is
                                       # collected at 5 ms). Whether that first write precedes
                                       # the OS spawn is NOT observable here — a `record_spawn`
                                       # deferred into the pid hook still writes pidless first
                                       # and the stage stays green (measured 2026-09-18); that
                                       # ordering is `spawn_background`'s oneshot gate, pinned by
                                       # the `process_registry.rs` tests that `lookup` a row
                                       # right after `register_running` before any pid is
                                       # reported. What the stage does falsify is a journal whose
                                       # first disk write is `record_child`'s (the row would
                                       # arrive with a pid). `kill -9` of the server
                                       # (TerminateProcess: no reaper) leaves the orphan alive —
                                       # asked of the OS, not of the server. Boot 2's reconcile
                                       # probes the pid and writes the `still_running_unattached`
                                       # tombstone with `ended_ms`; the bash `poll` hands the
                                       # model `lost_with_restart: true`, that status, the pid
                                       # and the `stop_command` (`taskkill /PID N /T /F` here),
                                       # and `kill` answers "kill was NOT attempted … run
                                       # `<stop_command>`" while the orphan stays alive. The
                                       # FIXTURE then kills it, the server is killed again, and
                                       # boot 3 RE-ASKS the still-running row: `exited_during_
                                       # restart`, "has EXITED", no stop command, nothing deleted
                                       # and `ended_ms` asserted equal to boot 2's stamp. Every
                                       # tool result is read by peeling the JSON layers off the
                                       # request log (the envelope is a string of a string
                                       # there), not by a regex over the line, and anchored on
                                       # the mock's tool_use ids so the previous boot's answer
                                       # cannot stand in for this one's. Windows sandbox
                                       # primitives are switched off for this stage only
                                       # (`QA_WINDOWS_SANDBOX_OFF=1`, `patch_r2.mjs` point 7); a
                                       # job whose row SETTLED within 2 s is exit 78 — instrument
                                       # unavailable, UNRUN, never green; no row at all is a FAIL.
                                       # From a worktree with no `.cargo/config.toml` the binary
                                       # lives in the shared target dir, so run it as
                                       # `CARGO_TARGET_DIR=D:/Workspace/Aleph/target SKIP_BUILD=1
                                       # bash qa/resume_boundary/run.sh tombstone` (the same env
                                       # every other stage here needs from a worktree).
#
# Two things hold the stages themselves honest, because a QA fixture is also
# code that can stop working without saying so:
#
#   * **Every stage has an assertion FLOOR** — the `FLOOR=` case block at
#     `qa/resume_boundary/run.sh:279-293` holds the measured counts;
#     deliberately not copied here — the rewind copy already drifted. Each
#     `drive` call is its own node process with its own counters, so the last
#     line a green stage prints is whichever phase ran last; for `claims` that
#     is the cost probe, which asserts nothing and prints `0 passed, 0 failed`.
#     A phase whose assertions all vanished prints the SAME line and still
#     exits 0. run.sh sums the counts and turns a stage RED when it passes
#     while measuring less than its floor. Adding an assertion raises the floor
#     in the same commit. The last full run of the roster (T23 part A, tree
#     `e3e31733a`, 2026-09-19) printed every stage at exactly its floor with
#     `rc=0`: claims 13 · denied 5 · rewind 11 · knobs 10 · holes 12 · parked 11
#     · unanswered 29 · ratchet 23 · parallel 30 · undecodable 30 · attribute 27
#     · tombstone 32 (ran; did not exit 78). That is a dated observation, not a
#     second copy of the floor table — when a number here and `run.sh` disagree,
#     `run.sh` is the one that was measured.
#   * **The binary the stages run is the shared one** — from a worktree pass
#     `CARGO_TARGET_DIR=D:/Workspace/Aleph/target` (see the `tombstone` row).
#     `SKIP_BUILD=1` is NOT valid after a `cargo clippy --all-targets` (that
#     leaves a 0-byte `aleph-server.exe`) nor after an integration build
#     (`--features test-helpers --test …` builds the bin target with that
#     feature); the runner rebuilds in both cases and its build step printing
#     `Compiling alephcore` is the tell. Run the twelve stages BEFORE clippy in
#     a verification sweep, not after. `KEEP=1` roots accumulate under
#     `%TEMP%\aleph-qa-resume-*` (six kept roots measured ~48 MB together at
#     the start of T23) and `cleanup` never removes a kept root — delete them
#     by hand between rounds.
#   * **Every stage is Node; the round-1 Python pair is gone** (r3). On this
#     Windows host `python3` and `python` are both the `WindowsApps` stub — no
#     output, exit 49 — so the round-1 `crash` / `attribute` stages had refused
#     to run here (exit 78) since r2 and were never re-measured. `attribute` is
#     ported above; `crash` is deleted rather than ported, because what it
#     proved — a dangling call is answered OUTCOME UNKNOWN and that text
#     reaches the model on the resumed run's next request — is the dangle →
#     boundary-repair path every stage above walks: `claims` pins its wire and
#     receipt faces, `denied` and `parked` pin the sentence the model is handed
#     (and that the dangle's disposition, not the restart, chooses it), and
#     `attribute` pins the OUTCOME UNKNOWN wording itself on a call that is
#     genuinely in flight.
./qa/session_order/run.sh        # the transcript's order and `session.truncate`, on BOTH
                                 # backends. Drives one conversation into a file-backed
                                 # server and a sqlite-backed one (separate scratch
                                 # ALEPH_HOMEs), stops each, rewrites its stamps
                                 # DESCENDING — the shape an import or a reconciler
                                 # produces, and the only shape that tells "recording
                                 # order" and "stamp order" apart — restarts, and asserts
                                 # the served order did not move, that `session.truncate`
                                 # reached the database (it answered INTERNAL_ERROR to
                                 # every call ever made on sqlite: two transactions, the
                                 # first shadowed rather than committed), that it kept the
                                 # HEAD, and that both backends destroyed the same rows.
                                 # Unit tests build both stores in one process and cannot
                                 # see the config key that picks one — which is how
                                 # `default_session_store_backend()` came to return "file"
                                 # under a doc saying `"sqlite" (default)`.

./qa/leftovers/run.sh            # converged tool DESCRIPTIONs + relocated-ALEPH_HOME hooks + [agents.defaults] roots

./qa/multiuser_audit/run.sh      # §5.22 round-6: the security trail is readable end to end,
                                 # a deactivation receipt reports what it measured, and revoking
                                 # a device credential names whose it was. Binds 0.0.0.0 for the
                                 # remote-pairing half — a loopback peer is authorised before
                                 # `bootstrap_ticket` is ever read, so a ticket redeemed over
                                 # 127.0.0.1 creates no device row, silently and successfully.
                                 # Node, not Python, and it shares `teamchat_rooms`'
                                 # `patch_config.mjs` rather than keeping a patcher of its own.
                                 # Round-10 added the freeze's fourth leg to the same stage, and
                                 # specifically its DECLINED arm: the patcher sets
                                 # `[heartbeat] enabled = false`, so this run proves the receipt
                                 # says the heartbeat leg did not RUN instead of reporting a zero —
                                 # a boot-time `decline(because)`, an absent wire field, and a CLI
                                 # sentence, none of which a unit test reaches together. The same
                                 # stage also pins the deactivation's bootstrap-ticket leg: the
                                 # count is zero here (the ticket was redeemed by the pairing
                                 # driver), and zero is the point — only a deactivation carries
                                 # that field, so the sentence appearing at all proves the server
                                 # measured it, it crossed the wire, and the CLI rendered it.
                                 # Round-10 also added stage 3b, `aleph users show`: the SAME
                                 # devices/spend/background-work join read while she is still
                                 # active. Until `users.get` existed the only way to learn what a
                                 # principal held was to deactivate them and read the receipt, so
                                 # the pairing between 3b's assertions and the receipt's is the
                                 # claim. It pins two fail-closed renderings the receipt cannot:
                                 # an unrecorded spend prints a sentence and never `0.00`, and the
                                 # declined heartbeat leg prints "NOT counted" and never a number.
                                 # Its cost warning is asserted family by family (background work,
                                 # devices, bootstrap tickets, channel senders), because a preview
                                 # that names two of the four effects the receipt below reports is
                                 # read by the operator as coverage.
                                 #
                                 # FLOOR: run.sh's own `[ "$FAIL" -eq 0 ] || exit 1`
                                 # — zero failures, and deliberately no number
                                 # here (the header carries no claim count
                                 # either, and says so). ⚠️ Like its two room
                                 # siblings, it enforces no MINIMUM assertion
                                 # count: a phase whose precondition stopped
                                 # holding fires nothing, shrinks the total and
                                 # still exits 0. The only defence is comparing
                                 # totals across runs, so record what a run
                                 # printed — 2026-09-04 cold: 38 passed.

./qa/teamchat_rooms/run.sh       # §5.22 round-8: three humans in one project room. A model's
                                 # `team_create` inside a room lands room-scoped; the activation
                                 # gate flips on the SECOND human (plain message observed,
                                 # @-mention dispatches, both broadcast live to the other socket);
                                 # a member run's approval card is addressable by the human who
                                 # SPOKE and not by the room's other member; `<room_context>` names
                                 # both members including the silent one; a child that room run
                                 # DELEGATES inherits the same block one spawn later; and each
                                 # project-page tab has a server-side effect. Same 0.0.0.0 + LAN-leg
                                 # reason as `multiuser_audit`. Node, not Python — see its run.sh
                                 # header.
                                 #
                                 # FLOOR: `drive_rooms.mjs`'s `report()` —
                                 # `process.exit(FAIL === 0 ? 0 : 1)`. Zero
                                 # failures, no minimum count; both driver
                                 # report paths add FAIL+1 on an exception, so
                                 # an abort is caught, but a phase that quietly
                                 # never fires is not. This one has a
                                 # cross-check the other two lack: its run.sh
                                 # header records the total an earlier
                                 # measurement saw, and a 2026-09-04 cold run
                                 # printed exactly that again.

./qa/agents_viz/run.sh claims    # §4.11 / §5.13 / §3.13 tasks+agents visualization: the two
                                 # severed wires the round fixed, each asserted by effect on a
                                 # real socket. `run.subagent_tree` reaches an UNFILTERED (TUI-
                                 # shaped) connection in its double-nested envelope; a filtered
                                 # connection gets it only after subscribing (a filtered-but-not-
                                 # subscribed socket gets NOTHING — the negative arm); the node
                                 # carries child_session and chat.history opens it. Plus the plan's
                                 # three carriers (live frames / RunSummary.plan / chat.history).
                                 # First run found RunSummary.plan had never left the server —
                                 # FEATURE_LOCATOR 附录 D.4.35. Reuses teamchat_rooms' mock
                                 # (QA-DELEGATE-BG / QA-PLAN arms) and config patcher. No pty:
                                 # aleph-tui is never launched (same call as btw_tui).
./qa/agents_viz/run.sh panel     # boot + hold with a minted session, prints the browser URL and
                                 # the one-line `delegate` / `plan` commands — the tree is a LIVE
                                 # projection, attach the browser BEFORE triggering.

# Embedded NSH Terminal QA. Use Core and Terminal provider from the same package.
NODE_PATH="$PWD/node_modules" python3 qa/terminal/nsh_terminal.py \
  "$ALEPH_SERVER" target/nsh-web-panel "$ALEPH_TERMINAL_PROVIDER" "$TERMINAL_REPORT" \
  --bundled --bookmark
                                 # Owned loopback Gateway, published NSH bytes and real PTY effects.
                                 # 私有回环 Gateway，校验交付的 NSH 与真实 PTY 效果。
export ALEPH_SERVER              # This must be an absolute path to the test binary.
unshare --user --map-root-user --net sh -ec '
  ip link set lo up
  ip addr add 192.0.2.23/32 dev lo
  exec uv run --offline --no-project --with "websockets>=15" \
    qa/terminal/history_access.py --server "$ALEPH_SERVER"
'
                                 # Linux only. Reuses the cached Python dependency above.
                                 # A separate admin and member consume actual device pairing
                                 # tickets. Owner history reads succeed; foreign reads remain
                                 # indistinguishable from requests for nonexistent sessions.
                                 # 非回环地址仅存在于本次测试的私有网络命名空间。

./qa/channels/run.sh             # both phases below
./qa/channels/run.sh reach       # feishu / line / qq really come up; msteams is the control.
./qa/channels/run.sh errors      # Lark throttle / refusal, via mock_lark.py's /__inject queue
                                 # exit code = failure count; the fixture prints every
                                 # assertion it ran. Deliberately no count here: the
                                 # first one drifted (16 in prose, 18 on screen).

./qa/plugins/run.sh manifest     # Claude Code manifest + marketplace unions through a real
                                 # load_all; a hook's ${CLAUDE_PLUGIN_ROOT} stored unspliced;
                                 # per-plugin config across a server restart
./qa/plugins/run.sh scaffold     # `aleph plugin init --type <rt>` output really installs and
                                 # loads — the CLI and the server are two authors
./qa/plugins/run.sh trust        # owner trust: default posture, enforce, vouch, restart,
                                 # withdraw. Three restarts, because the policy is a LOAD gate
./qa/plugins/run.sh browse       # marketplace contents are listable, and a name found that
                                 # way actually installs; the CLI's `plugin marketplace browse`
                                 # prints the same rows with their marketplace column. Only a
                                 # real boot proves the bundled extractor, the resolver and
                                 # the RPC agree (a unit test can build the layout — the bug
                                 # this round pinned was a sentinel resolved as a relative
                                 # path by the lookup side only)
./qa/plugins/run.sh marketplaces # the *registration* surface — different from `browse`,
                                 # which lists a marketplace's contents: list / add / remove,
                                 # and the removable bit the Panel draws its button from.
                                 # Needs it because the built-in `aleph-official` is injected
                                 # into every `list()` and refused by every `remove()`, and
                                 # on a fresh install it is the only row on screen — whether
                                 # the Panel draws a Remove button the server would refuse is
                                 # a question only the real manager can answer; the CLI's
                                 # typed row names the server-side refusal in place
./qa/plugins/run.sh panel        # BOOTS AND WAITS: the same market-panel surfaces through
                                 # the browser, plus the source classifier (a Windows path
                                 # like `C:\dir\mk` must come back tagged 'local', named
                                 # 'mk', with a refusal about a missing path — not
                                 # classified GITHUB and named 'c:\dir\mk'). Needs `just
                                 # wasm` first (debug `rust_embed` serves dist/ from disk);
                                 # a stale dist renders the previous round and every
                                 # assertion below passes or fails for the wrong reason

./qa/mcp_face/run.sh handshake   # MCP server face: three versions negotiate to themselves,
                                 # unsupported → 2025-11-25, sessions minted / 400 / 404
./qa/mcp_face/run.sh tools       # tools/list ⊆ [mcp_server].expose on the REAL registry;
                                 # a read-only call answers text, isError:false
./qa/mcp_face/run.sh auth        # LAN request: 401 without / with a wrong bearer, the shared
                                 # gateway token admitted (SKIP without a LAN address)
./qa/mcp_face/run.sh list_changed # plugin_manage disable/enable → SSE list_changed and the
                                 # plugin's tool leaves / re-enters tools/list
./qa/mcp_face/run.sh deny        # unexposed → -32602; confirmation-gated with NO operator
                                 # surface → isError:true naming the Panel
./qa/plugins/run.sh visibility   # a plugin under a registered project's .aleph/plugins
                                 # reaches the model — skill index, agent catalog, joined MCP
                                 # tool — only for a run bound to that project; the oracle is
                                 # the mock provider's request log, never plugins.list. The
                                 # daemon starts from $QA_ROOT so the project-less run's CWD
                                 # fallback names no project
./qa/plugins/run.sh scope        # MCP plugin enable → disable → enable through `plugin_manage`;
                                 # the slash entry AND the server's tool leave and re-enter
                                 # `tools.catalog` each time (polled — the mount enqueues the
                                 # server start). Also greps the log for a mount that ran
                                 # before its handle was installed. Every `plugins` stage
                                 # needs python3 (the preamble's config patcher is python):
                                 # without it the script is UNRUN (exit 2), never PASS.
./qa/plugins/run.sh command      # `/cmd args` → the command's rendered body (with $1 / ${2:-d}
                                 # substituted and an un-approved !`cmd` withheld with the
                                 # operator placeholder) is in the messages the MODEL received;
                                 # the persisted turn stays raw; the withheld command is pending
                                 # on `aleph-server hooks list`; the listing is gated (disabled →
                                 # the command is gone, enabled → back)
./qa/plugins/run.sh exit2        # a `>&2; exit 2` PreToolUse hook — Claude Code's most common
                                 # idiom, matcher spelled `Read` — fires once un-approved (the
                                 # control: the tool runs). `aleph-server hooks test` REFUSES to
                                 # review it without ALEPH_HOOK_ALLOW_SHELL_METACHARS=1 (pinned,
                                 # not endorsed); with it, it is approved, then it blocks
                                 # file_read and the model reads `tool file_read was refused by
                                 # a policy hook: <stderr>` — with nothing (no `switch=`, ladder,
                                 # "try a different tool") routing it around the block
./qa/plugins/run.sh subagent     # a command's `allowed-tools` also bounds the `subagent` child
                                 # it delegates to; the control (a plain turn) proves the same
                                 # child otherwise carries `bash`
./qa/plugins/run.sh cc-cache     # ~/.claude/plugins/installed_plugins.json → discovered, origin
                                 # claude_cache, DISABLED (no command, no MCP tool, no server
                                 # process); the model's `plugin_manage` enable is refused with a
                                 # `Permission denied:` label on the agent turn AND tools.invoke;
                                 # the operator's `plugins.enable` works and is durable; its
                                 # `.mcp.json` server (no aleph.runtime) reaches tools.catalog;
                                 # a model file_read under the plugin root is denied by the
                                 # protected-location rule (R2-I2, accepted compat cost, pinned);
                                 # nothing under ~/.claude is written (find -newer AND a content
                                 # digest). The command/exit2/subagent/cc-cache stages export
                                 # ALEPH_ACTIVATION_GATE=fatal.

./qa/winshell/run.sh all         # ~28 s. WINDOWS ONLY (loud SKIP elsewhere, never a pass). The
                                 # seven facts the pwsh-as-Windows-shell design rests on, asked of
                                 # the HOST's PowerShell. No server, no config, no port, nothing
                                 # under ~/.aleph — the only fixture here that boots nothing. It
                                 # exists because those numbers were measured once in a chat
                                 # window, and a number nobody can re-derive is a number nobody
                                 # can check (判据 §18). Stages: resolve / encoding / exit /
                                 # comment / length / profile / env, or `all`.
                                 #   Nothing is copied: the prologue, the epilogue, the argv
                                 # flags, the two separators joining them and the environment
                                 # allowlist are DERIVED from src/utils/shell.rs and
                                 # src/builtin_tools/code_exec.rs (`derive_ps_contract.mjs`; run it
                                 # alone to see what it read). A hand copy would be a second
                                 # statement of one fact. The ONE thing deliberately not derived
                                 # is where pwsh lives — `resolve` walks PATH with PATHEXT itself,
                                 # because reading the path out of the product would make the
                                 # fixture agree with it by construction.
                                 #   Every stage can be made to say NO:
                                 # `QA_WINSHELL_FALSIFY=prologue|epilogue|join|length|profile|env|
                                 # resolve` breaks exactly one input and the named stage goes red.
                                 # All seven were run that way on 2026-09-05 and all seven did.
                                 #   FLOOR: `FLOORS` in probe_pwsh.mjs — 18 gated checks for `all`;
                                 # below that the run goes red even with zero failures, because a
                                 # stage whose checks vanished prints a green summary too. OBSV
                                 # lines are observations and are deliberately not counted. The
                                 # floor earned itself on its first day: one run in eight came
                                 # back 16/18 (a `profile` spawn died, and that stage aborts its
                                 # arm rather than average over a failed spawn). Not reproduced in
                                 # six runs since. `profile` now retries a broken spawn ONCE and
                                 # prints how many needed it — a retry that is not counted is a
                                 # failure hidden rather than survived.
                                 #   ⚠️ Two instrument traps it is shaped around, both of which
                                 # silently flip an answer the SAFE-LOOKING way: (1) a literal
                                 # 中文 in the argv confounds the encoding measurement, so the
                                 # non-ASCII string is built from code points; (2) Node's
                                 # `spawnSync({env})` is NOT Rust's `env_clear()` — libuv copies
                                 # eleven names (TEMP among them) out of the parent, so the `env`
                                 # stage drives both arms through a pwsh launcher that calls
                                 # `ProcessStartInfo.Environment.Clear()`. Measured: 3 variables
                                 # the product's way vs 13 through Node, and only the first
                                 # reproduces the empty TEMP.
                                 #   Its first run corrected the tree it was written against: the
                                 # `PS_PROLOGUE` doc comment says the code page is "a property of
                                 # the invocation form, not of the host" (65001 via -Command, 936
                                 # via stdin). Measured here, BOTH forms answer 936 without the
                                 # prologue and both follow the console's code page. The
                                 # conclusion survives — the prologue is more necessary, not less
                                 # — but the stated reason does not reproduce. Stage 2's `2d`
                                 # line reports that and does not gate on it: a wrong reason in a
                                 # comment is a documentation defect, and gating it would turn a
                                 # host that MATCHES the comment red for being correct.

./qa/rooms_channel_bind/run.sh   # §5.22 round-9: a channel GROUP conversation bound into a project
                                 # room. Three real identities, a webhook channel (the binding key is
                                 # (channel_id, peer_kind, peer_id) and the mechanism does not know
                                 # which transport it is — webhook is the only kind a fixture can
                                 # drive with one signed POST). It measures the note's partition in
                                 # $ALEPH_HOME/metadata.db, the metadata.json under data/sessions/,
                                 # and room context in the mock model's request log. Gateway RPC and live
                                 # frames verify roster visibility and legacy thread compatibility.
                                 # / 同时检查存储归属、模型房间上下文、名册变更后的会话与事件，
                                 # 以及历史线程绑定的列出与解绑。 Carries the three
                                 # negative arms that make the positive ones mean something (a paired
                                 # non-member stays personal; an unpaired stranger runs on bare `main`
                                 # with no room block; a member's projects.channel.bind is refused),
                                 # and one addendum where a genuine store failure must answer
                                 # "unknown" rather than "nothing to move".
                                 #
                                 # FLOOR: `drive_bind.mjs`'s `report()` —
                                 # `process.exit(FAIL === 0 ? 0 : 1)`. SKIPPED is counted and printed
                                 # but NOT gated, so a skipped scenario still exits 0 — read the skip
                                 # count, it is not part of the floor. 2026-09-04 cold: 52 passed, 0
                                 # skipped. ⚠️ Its addendum D (does the room-settings channel section
                                 # survive a narrow viewport) is a BROWSER claim; a shell run neither
                                 # makes it nor breaks it, and it has not been looked at since the
                                 # fixture shipped.

./qa/spend_budget/run.sh         # §5.22 round-7's per-principal dollar ceiling. Every assertion reads
                                 # an EFFECT (a ledger row on disk, a wire error code,
                                 # a CLI table, a survived restart) rather than counting an RPC's
                                 # "it returned 200"; two of them read `spend_ledger` with
                                 # `sqlite3` directly rather than through `spend.query`, which is
                                 # what makes them evidence about the LEDGER and not about the
                                 # handler that reads it back. This is the fixture the root
                                 # CLAUDE.md `src/spend/` row routes to.
                                 #
                                 # FLOOR: run.sh's own `[ "$FAIL" -eq 0 ] || exit 1`.
                                 # Deliberately no count here — an inline number
                                 # for a set the script itself owns is the shape
                                 # the five rewind/claims/denied/knobs/holes
                                 # floors were removed for.
                                 #
                                 # NEEDS A REAL python3, and therefore does not run on a
                                 # Windows host, where the only `python3` on PATH is the
                                 # WindowsApps stub: it prints nothing and silently does
                                 # nothing, so a heredoc leg no-ops and the run dies far
                                 # from its cause. (No exit code is written down here —
                                 # it is stub-version dependent, and the operative half
                                 # of the sentence is the silence.) Its sibling
                                 # `multiuser_audit` was ported to Node; this one was not,
                                 # deliberately: `spend_rpc.py`, `mock_anthropic.py`, the
                                 # float comparisons and the `jf` helper are a much larger
                                 # surface than a port should carry in one round. On such a
                                 # host it is UNRUN, which is not the same as passing.
```

`plugins` uses a **short scratch root under `/tmp`** rather than `$TMPDIR` like
its siblings. The hook inventory elides action labels at 80 characters — a
documented "what is wired up" listing — and macOS spells `$TMPDIR` as a
48-character path, so under it the elision lands mid-path. Phase C was written
to read the install path expanded into a plugin hook's command — which was the
defect: P4.14 F-1 showed that splice runs a root named `r $(touch M)` as code.
Since P4.16 phase C asserts the opposite: the command comes back exactly as the
plugin wrote it (`sh ${CLAUDE_PLUGIN_ROOT}/m.sh`), with the install path absent.
Don't tidy the scratch root back without re-reading phase C.

Two of this fixture's own assertions were wrong before they were right, and both
mistakes are the kind worth naming. Phase C first read `commands.list`, which
serves a name/description tree and never a body: "no unexpanded
`${CLAUDE_PLUGIN_ROOT}` survives" passed there because the string cannot appear
either way. And the trust scenario first asserted "something is still loaded"
after enforcement, read 0 of 91, and looked like a regression — but 88 of those
rows are bundled *skills*, which are not plugin manifests and report `error`
before and after alike. The claim that actually discriminates is that
enforcement moves exactly the plugin rows and nothing else.

`nsh_s2_shell` exercises the responsive NSH Panel at 390 and 1100 px over direct
and proxied TLS. The bookmark inventory verifies the real Core methods on
navigation and reload. / `nsh_s2_shell` 在双 TLS 与双宽度下检查响应式 NSH Panel，
入口台账断言首次导航、刷新和真实 Core 请求。

`browser_managed` needs **no mock provider** in every scenario but
`exec-offload`: it drives `tools.invoke`, which runs a tool without an agent
turn, so nothing in the run needs a model. It does need a real `playwright-cli` (pinned via config so the
run never triggers the network install path) and a browser it can launch —
which is the entire point. It exists because four defects survived four rounds
of unit tests: the managed driver, which is the DEFAULT driver, never issued
`playwright-cli open`, so every tool answered "the browser is not open";
`--headed` was prepended to `tab-new`, which rejects it outright; no line of a
real `tab-list` parsed, so the post-navigation SSRF audit ran over an empty
listing; and the PDF engine drove the same never-opened session. Every one of
them is invisible to a fake backend.

The second round of it (`tools` / `frames` / `reap` / `pdf` / `existing`) found
seven more, and the shape repeats: **a fake backend answers the question the
code hoped for.** `browser_type` passed a ref as an extra positional to a CLI
verb that takes one (`type <text>`, unlike `fill <target> <text>`) and had never
once succeeded; `wait_for` searched `evaluate`'s output for a sentinel that is a
literal inside every probe it builds, and the CLI echoes the script it ran, so
**every wait on the default driver reported "found" on its first poll**;
`playwright-cli` reports runtime failures with **exit code 0**, so
`browser_pdf` answered "Saved PDF to <path>" for a file it had been refused
permission to write; naming `outputDir` (the round-1 fix for cwd litter)
silently narrowed the CLI's allowed write roots, breaking screenshot / pdf /
session-save / upload at once; `browser_upload` never opened the file chooser it
needs; a persistent profile closed by the idle reaper phrased its "not open"
refusal differently from an unknown one, so the lazy relaunch never fired and
the reaper bricked what it reclaimed; and on the *other* driver
`browser_wait_for(text=…)` sent a string where the MCP schema has always
required a list.

The third round widened `existing` from three verbs to every verb the Chrome
DevTools MCP driver has, and found four more — all of the same shape, all
invisible to a fake backend, because **a wire contract with an external server
is settled by that server's schema and by nothing else**:
`browser_fill_form` sent its array under `fields` where the schema requires
`elements`, so it had never once filled a form; `browser_evaluate` handed back
the server's prose (`Script ran on page and returned:\n\`\`\`json\n…`) instead of
the value, which is the same defect the managed driver was fixed for in round 2
and which left the two drivers answering one call with two shapes;
`browser_select` routed through the MCP `fill`, which cannot interact with a
`<select>` at all (`fill_form` fails identically — same locator), so no dropdown
had ever been set on that driver; and `browser_upload` failed for **every path
outside the OS temp directory**, because chrome-devtools-mcp v1.6.0 added a path
guard that applies to clients which do not negotiate MCP `roots`, and Aleph
declares `sampling` only.

That last one also cost a false conclusion worth remembering: the guard was read
in a cached copy of the server picked with `ls | tail -1` — version **1.3.0**,
where the guard really is inert — while `run.sh` picks the newest by `sort -V`,
which is **1.7.0**. The source said "no restriction", the machine said "Access
denied". *Check the version you are actually running, not the one you happened
to open.*

The same round added `exec-offload`, which exists because a branch can be
unreachable from a whole surface: `browser_exec`'s spill is keyed by a tool call
id the harness Act phase mints, and `tools.invoke` has none, so over that surface
the tool always takes its other branch. It is the only browser scenario with a
mock provider, and its oracle is the mock's **request log** — turn 2 carries
turn 1's `tool_result` verbatim, which is what the model saw; the tool's RPC
reply is a different thing on a different path.

Three of the five scenarios exist to make a specific claim non-vacuous:
`frames` proves the iframe is cross-origin **before** asking whether the
snapshot reaches into it (a same-origin frame would satisfy every later claim);
`reap` runs a second profile with a far-future timeout, because "the idle one
was closed" and "everything was closed" are otherwise the same observation; and
`pdf` starts the server with `playwright-cli` **off its PATH**, because
otherwise "the engine honored the operator's pinned `binary_path`" and "it found
a binary on PATH" pass identically.

Knobs (all optional): `KEEP=1` keeps the scratch dir, `SKIP_BUILD=1` reuses the
binary already at `target/debug/aleph-server`, `QA_ROOT=<dir>` fixes the scratch
location, `GATEWAY_PORT` / `MOCK_PORT` move the ports (use distinct ones if you
run two scenarios at once).

Each run creates its own scratch `HOME` / `ALEPH_HOME` and deletes it on exit.
Nothing touches your real `~/.aleph` — which matters more than convenience: two
processes on one vault is a documented way to lose vault data
(`PROCESS_MANAGEMENT.md`).

## `browser_dual` — the dual-engine stack against a real obscura

`browser_dual` needs two real binaries and says so at second zero: an obscura
(`ALEPH_QA_OBSCURA`, else `~/.aleph/runtimes/obscura/<pinned tag>/obscura` — the
tag `run.sh` reads from `obscura_tag!` in `src/runtimes/specs.rs` — else
PATH — **obscura is never put on PATH**, so a bare `command -v` finds nothing on
a machine that installed it through Aleph) and — for `open`, `reap` and
`switch` — a Chrome (`ALEPH_QA_CHROME`). A missing one exits **69, not 0**. `provision`
additionally needs the network and exits 69 without it, for a reason below.

It exists because the things this round can get wrong are invisible to a fake
engine. **`stall`** is the only place a refusal is produced by an engine that is
genuinely wedged — measured on v0.2.2, a page busy-loop blocks *every* command
on the connection, including `Target.getTargets`, which the source survey lists
as lock-free (a raw `Target.getTargets` issued 1.5 s after the navigate answered
4.32 s later); obscura then ends the page's own task at its autonomous budget
and recovers, so the stage also asserts that the engine answers again and that
the page's script was *terminated* (`document.title` never becomes `done`)
rather than finishing. **`caps`** probes every row of the capability table by
EFFECT against the obscura **Aleph launched** — reached through the engine
sidecar, never one the script starts itself, because `file_upload` is
`unsupported` precisely *because Aleph does not pass `--allow-file-access`*, so
the row is a property of the argv as much as of the binary. Round-1 (2026-09-24)
added two rows — `ref_precheck` and `effect_probe` (FL §3.12 第四轮 ②④) — that
this stage did not probe until 2026-09-26 closed the gap: `ref_precheck` is
probed at the GATEWAY layer (the check lives in the tool layer, not the engine:
snapshot mints a ref, a navigation ends its generation, and the click must come
back refused with the stale-ref prose and the `recovery: {"category":"stale_ref"…}`
trailer); `effect_probe` is probed by three raw-CDP premises — window-global
persistence (holds), node-level delivery of synthetic `Input.dispatchMouseEvent`
(holds; window-level capture listeners see NOTHING on this engine, which is why
the production probe installs on the node), and the read-back after a
self-navigating click (FAILS: the click navigates, the window flag dies with the
document, and the read-back answers a clean null on the new document —
indistinguishable from "never landed"). So obscura's row stays `Unsupported`,
now as a measured verdict on v0.2.2 rather than a fail-closed unknown, and its
probe asserts the refusal reaches the model, never a fabricated verification.
**2026-11-25 (v0.2.7):** the read-back still answers a clean null there, but
the production probe now writes a per-arm document nonce
(`window.__alephProbeDoc`) and premise 3 measures it GONE on the new document,
so the null is detected and the action is reported Skipped, not
`EffectNotDelivered` — the row flipped to `Supported` on that reading. The same
re-run moved `drive.py`'s `MEASURED_ON` to 0.2.7: a click-driven navigation now
turns the loader over (the refusal names the navigation), and the inline link
now has a box and is clickable by ref.
Round-2/C2 (2026-09-30) added the `screencast` row: `Page.startScreencast{jpeg}`
is fired at the Aleph-launched obscura and the frames are READ, under the
C1-tightened criterion — arrival alone is not usability, a frame counts only
when its data base64-decodes AND starts with the JPEG magic (FFD8); every frame
is acked after its check (the production pacing direction), the probe's own rAF
loop is asserted to advance first (a silent stream on a frozen page would blame
the engine for the fixture), and "frames after stop" counts only frames
arriving after stop RESOLVED — obscura measurably has 1–2 in flight during the
stop round-trip, and counting those would certify a tighter stop than the
engine promised. Measured Supported on v0.2.2 (12/12 decodable, acks accepted,
clean stop), and the chromium row's first real-machine reading (Chrome 151,
full ffmpeg encode leg included) lives in the probe that certified it:
`docs/superpowers/specs/2026-09-27-browser-recording-design/probes/`.
Round-2/C3 (2026-10-01) added the `error_events` row: an ASYNC throw (a
synchronous one is entitled to live only in the evaluate call's own
exceptionDetails) whose callback is PROVEN to have run — a window flag is set
before the throw, so a silent event stream is attributable to the engine and
never to the fixture (判据 §2) — and the `Runtime.exceptionThrown` event must
arrive naming the probe marker. Measured Unsupported on v0.2.2: the event
never arrives (two independent readings — this stage and
`docs/superpowers/specs/2026-09-30-browser-qa-design/probes/qa-events-probe.mjs`
— agree), the second silent-miss of its kind after
`Page.javascriptDialogOpening`. The same probe took the hitchhiked reading
C3 Task 1's death detector needed: obscura DOES emit `Target.targetDestroyed`
for the `Target.closeTarget` shape (targetId matched), while `Page.close` is
unimplemented on this build (recorded unprovocable, not a reading); chromium
(Chrome 151) delivers both destroy shapes AND the exception event, which
upgraded its `error_events` row from the same-pump inference to a measurement.
The tool face of `error_events` — the `[error]` line Aleph's own event pump
folds into the console ring, which is what `browser_qa`'s check_errors
consumes — is asserted only when the engine half delivers: an engine that
never emits the event has nothing to fold, and redding the stage for that
would blame our code for the engine's silence.

**`switch` is the only place spec §5.5's "the login survives" is a fact rather
than an intention.** Its load-bearing claims are the two no RPC can see: the
cookie set on obscura comes back out of chromium's jar (the migration really
re-stated it over CDP — the two engines persist different formats and neither
reads the other's, so nothing is handed over), and the obscura process itself is
**gone** — a switch that leaves the old browser running is indistinguishable
from a correct one from every tool-face angle. It also proves the profile's LIVE
engine moved: every verb after the switch resolves its engine from the profile,
so `browser_cookies list` and `browser_tabs list` answering at all is the
evidence, and without it they would answer `EngineMismatch`. And it is the only
real-machine exercise of the approval **inheritance** `ActionType` promises: the
policy fixture writes `browser_open` and no `browser_switch_engine` key, so a
switch that runs at all is `inherited_from` doing its job.

**`escape` has two invocations and the second one is the point.** `resolve_binary` has three
routes and only the third consumes a `playwright-cli`; pinning the browser (`ESCAPE_ROUTE=pin`,
the default) makes route 1 answer and is the cheapest proof that the escape hatch no longer demands
a launcher. But it proves it **on a configuration the fixture chose**, and `prefer_system_browser`
defaults to `true` — route 2 is what most hosts take. `ESCAPE_ROUTE=system` removes the pin and
leaves that default alone, so discovery has to find the browser itself. Covering only route 1 would
repeat the mistake that hid this defect for a whole branch: a green covering the shape the fixture
happens to have (判据 §3), with the conclusion's scope read off the directory instead of the method
(判据 §18). Each invocation asserts WHICH route answered, against
`ChromiumSource::label()`'s own strings, so neither one's green can be mistaken for the other's.

⚠️ **Route 2 can be UNRUN, and that is a real outcome rather than a failure.** A host with no
system Chromium where `discovery::find_chromium_preferred` looks cannot exercise the default route;
the stage says `[UNRUN]` and declines, the way `spend_budget` does without a real `python3`. The
discrimination is read from **the resolver's own sentence** (`no system browser (…)` inside
`tried`) rather than guessed from `$ALEPH_QA_CHROME`'s path — any other failure is a real one and
is asserted. **Do not install a browser to make this green**: a fixture that arranges its own
subject has stopped measuring the host.

**`escape` is the one stage whose subject is a host this machine is not.** Every
other fixture here runs where `playwright-cli` sits on `PATH`, so every
`browser_open` in them passed through a `managed_cli_path` that answered `Some`
— which is why 284 green assertions could not see that `ChromiumEngine::launch`
demanded a launcher **before** `resolve_binary` chose a route, and refused a
pinned Chrome for the absence of a tool two of the three routes never consult.
The branch's own probe names that host by name (*obscura installed, no
`playwright-cli`, no `npx`*), and it is the host the escape hatch exists for.

**Hiding a tool is harder than it looks, and the stage asserts its own axis for
that reason.** The first draft scrubbed `PATH` and the escape hatch opened —
which read, for a moment, like the defect not existing. The stage's
*is-my-axis-real* claim said otherwise: `managed_cli_path` also reads the
runtime ledger, and the ledger is filled by `runtimes::probe`, which searches
**well-known install directories no PATH contains** — fnm's among them, found
via `$FNM_DIR`. So the axis is three things (PATH entries dropped, fnm/npm/asdf
env unset, scratch `$ALEPH_HOME`), the ledger is read at **both** ends of the
run because that probe writes lazily, and the predicate is
`CapabilityLedger::executable` — *not* "the name appears in the file", which was
the second wrong instrument: the ledger carries a `missing` entry for every
capability it knows about, and a claim that read the name went red on a run
where the launcher had correctly found nothing (判据 §18).

**The control is inside the stage**: `default` must still open on obscura. Without
it, "chromium refused" and "the PATH surgery broke this server" are the same
reading, and a negative result with two explanations has measured nothing.

**And `switch` is where spec F2 lives — the branch's own declared merge blocker,
and the only place either engine is compared against the other.** The stage
snapshots `index.html` on obscura, switches, and snapshots the *same tab on the
same page* with `browser_snapshot` again, then compares the **multiset of
`(role, accessible name)` keys** carried by the `[ref=…]` lines. Two things make
that a measurement rather than a formality, and both are stated in
`drive_switch.py` above `_quoted_at` rather than here:

* **the key excludes the ref id, `@x,y wxh` geometry, state tokens and the
  header** — each because it is a *different question* (ref ids are re-minted per
  capture and differ between two snapshots on ONE engine; geometry is a
  measurement, and obscura's zero box on inline elements is already known and
  already reported in the header's `no_box=` token);
* **it is a multiset, not a set**, because name-driven absorption can make one
  engine print one line where the other prints two — which changes how many
  things the model can address, and a set would hide it.

What remains comparable — which elements earn a ref, their roles, their
accessible names, their multiplicity, and the exact text of every addressable
text leaf — is the whole of what an agent's plan is written against. **A
difference here is a finding to report, never a tolerance to widen**: the
neighbouring axis already has a negative reading (round 8's `missing=['Drag
source']` under `cdp` vs `missing=[]` under `playwright_cli`, same page,
reproduced 2/2), which is why the fixture page carries that element too.

The stage also prints both sides in full on a PASS, and dumps both whole trees
on a FAIL. A green comparison whose inputs are invisible is a number without its
predicate; a red one that names `generic ''` and not the element is unactionable.

**The comparison does NOT come back empty, and the difference is pinned rather
than tolerated or left red.** Chromium offers addressable elements obscura does
not, because the sixth of `roles::is_interactive`'s six disjuncts
(`clickable_hint`, i.e. Chromium's `DOMSnapshot.isClickable`) is the only one no
obscura capture can fill — so an element whose only clickability evidence is a
script-attached listener earns no ref there. Falsified rather than merely read:
giving such an element `cursor: pointer`, a signal both engines report, makes
the difference vanish.

⚠️ **This paragraph is a READER of the pin, not a second copy of it.** The pin
itself — which keys, which obscura build, which date — lives in
`drive_switch.py` beside the reasoning that earned it, and deliberately has no
second home: a status restated here is a status that drifts, and this file has
done that before. Do not add the stage's PASS count to this sentence either.
What is worth knowing from outside the fixture is only the SHAPE:

* the gap **growing or changing shape** is red — a key the pin does not name is
  a new divergence and is not covered;
* the gap **closing** is *also* red, and says so in those words: obscura has
  started offering something it did not, the pin has expired, and its failure
  text names the three places to delete — the pin, `browser_snapshot`'s
  DESCRIPTION clause about JS-listener clickables, and FL §3.12's narrowed
  interchangeability sentence;
* the obscura build the pin is dated to is **read from the running binary**, so
  a version bump cannot quietly outlive the measurement.

The class matters more than any instance: it is every element whose only
clickability evidence is a JS-attached listener, which is why the fixture
carries a block `<div>` + `addEventListener` as its representative rather than
the inline `<label>` the first run caught by accident.

**`provision` cannot use a local fixture release, and that is the product's
trust model rather than an omission.** `ReleaseSource::for_runtime` pins the
release *metadata* — and therefore the expected sha256 — at `api.github.com` and
never at the operator's mirror, and `configured_host` discards any
`download_host` that is not `https://`. A loopback `python3 -m http.server` can
supply neither half, so the stage installs from the real release and says out
loud, as `[UNRUN]`, that the tampered-digest refusal is not exercised here
(`github_release.rs::a_digest_mismatch_installs_nothing` owns it). What it
asserts instead is the claim no unit test makes about a real socket: with the
asset mirror pointed at a dead https host, the install fails on **the release
asset bytes** while the checksum fetch — which would have named itself — did
not follow the mirror.

**`reap` does not expect a live chromium to be spared, and an earlier draft
did.** `reap_orphans` decides per record: a sidecar's pid whose argv names that
sidecar's own `data_dir` under that record's own engine flag is killed, so both
engines' orphans go and neither is the other's control. **The control that can
actually go red is a fabricated sidecar record.** The stage writes
`neighbour-probe.json` beside the genuine one, carrying the RECORDED
`--storage-dir` and the pid of a live obscura whose own `--storage-dir` is a
**prefix-neighbour** of it (`<store>-neighbour` against a record of `<store>`).
`argv_names_dir` compares whole argv words, so that record takes the
recycled-pid arm and nothing is killed; an implementation that joined the argv
and used `contains` finds `--storage-dir=<store>` inside
`--storage-dir=<store>-neighbour` and kills a browser that was never ours. That
is the `work` / `work-archive` case `argv_names_dir`'s own doc names.

**An obscura the registry never recorded is NOT that control**, and this fixture
tried it first. Measured: under exactly that substring mutation the stage stayed
green, because `reap_orphans` iterates **sidecars** and reads each record's pid —
a process nothing recorded is never examined. The unrecorded control only ever
proved the sweep is registry-scoped (判据 §3). It is written down here because a
README describing the weaker experiment reads as evidence for a guarantee nobody
established.

**A KNOWN GAP assertion has three states here, not two.** The `click` stage's
"this inline link has no rect" is dated to the obscura build the harness
actually finds; on any other build it prints `[UNKNOWN]` and settles nothing.
Reporting PASS for "the gap is still there" on a build nobody measured would be
vouching for a reading this run never took (判据 §18).

### `click` — why a stale ref needs TWO layers, one of which the fixture had to discover

Aleph decides a ref is stale two ways, and the `click` stage exercises both
because on the default engine **neither one covers the other's case**:

* the **document** layer — the event pump folds `Page.frameNavigated` into
  `RefTable::reset_for_document`, so a ref minted before the document changed is
  refused as `the page navigated`, ahead of the wire;
* the **node** layer — `resolve_target` asks the resolved object
  `this.isConnected`, one question in one place, the same JS on both engines,
  answering `that element is no longer in the page`.

The second is not a belt-and-braces addition. Measured on obscura v0.2.2
(2026-09-19, both routes in one run): a navigation driven by
`Input.dispatchMouseEvent` — **which is exactly what `browser_click` does** —
emits one `Page.frameNavigated` carrying the **OLD** `loaderId`, and
`Page.getFrameTree` afterwards still reports the old one. A navigation driven by
`Runtime.evaluate("location.href=…")` turns the loader over properly. So for the
commonest thing a model does, clicking a link, **nothing loader-based can fire on
this engine** — not the pump, not `PageState::build`'s reset, not `navigate()`'s
boundary — and the node layer is the only thing that can answer.

That is why the stage has a **dated** claim recording the click-route asymmetry
(a build that fixed it would legitimately produce the other sentence, and this
harness must say `[UNKNOWN]` rather than fail a build for being better) and a
plain claim on the script route, which is the document layer's only real-machine
falsifier. Before Task 18b there was no designed refusal on either route on this
engine: the click was stopped by `DOM.scrollIntoViewIfNeeded` failing and by
`OCCLUSION_JS` throwing on an object with no `getBoundingClientRect` — two
engine-side accidents, both removable by a two-line change that reads as a
cleanup, as Task 18's fix round demonstrated by making exactly that change and
watching `browser_click` on a dead ref report `success: true`.

## `announce` — and the wall it hit on its first run

The background-`bash` completion announce is a *runtime* claim a unit test
cannot reach: a job that finishes AFTER its run ended used to finish into an
empty room. The cure spends a provider turn nobody's client asked for, so the
oracle is the mock's `observations.jsonl` — a request whose conversation carries
`[system] Background process N finished`, arriving after `run_finished`.

**On real hardware the announce mechanism works.** The session log shows exactly
the claimed shape: `run_finished` for the spawning run, then a `user_message`
carrying the notice, then a **second `run_started`**. Nobody's client sent that
message. All three scenarios now pass on real hardware — `outlive` 7/7,
`collected` 4/4, `midrun` 5/5.

### The bigger thing the first run found (fixed 2026-08-16)

The first run of this fixture never got as far as an announce claim, because
`bash` never executed at all:

> `exit_code: -1`, `stderr: "Capability denied: cwd outside workspace root"`

Two subsystems answered *"where does this session work"*, and they never agreed:

* `tools/adapters/registry_adapter.rs::execute` injected `default_working_dir`
  into every `bash` / `code_exec` call that omitted `working_dir`. Its value was
  `effective_workspace` — the project override, else the **agent** workspace
  `~/.aleph/workspaces/<agent_id>`.
* `sandbox/workspace/mod.rs::for_session` put the session's cwd at
  `~/.aleph/workspaces/<sha256(session_id_json)[..16]>` and refused any cwd
  outside it.

A 32-hex directory name is never an agent id — nor a project path — so the
injected path was always outside. Verified on the observed run: the session dir
was `2f5185e22a04f821e25984a77d161ac3`, exactly
`sha256('{"type":"main","agent_id":"main","main_key":"main","epoch":1}')[:32]`,
while the agent workspace was `workspaces/main`. Sandbox `enabled = true` is the
generated default (and disabling it swaps in a `NoopSandbox` that refuses
everything), so this was not a fixture artefact: on a default install, every
shell call that omitted `working_dir` was refused.

Four rounds of unit tests missed it because each drove one half against a
stand-in for the other: sandbox tests build a `SandboxCommand` by hand (no tool,
so nothing injects), tool tests run against a fake sandbox (injection, but no
containment check). **Only a real run puts both halves in the same process** —
which is what this fixture does, and what `tests/exec_workspace_jail.rs` now
does hermetically.

**The fix**: the authorised workspace no longer travels through the tool's
model-writable `working_dir` argument. `run_agent_loop` publishes it on
`sandbox::context::EXEC_WORKSPACE` — a channel nothing on the model's side can
write — and `WorkspaceSandbox` uses it as the jail root. `working_dir: None` now
means "wherever this run works"; a relative `working_dir` resolves *under* that
root instead of being silently replaced by it; an absolute one outside it is
still refused. Callers with no run in scope (cluster node file commands, direct
callers) keep the per-session hash directory.

### `getcwd` noise under `$TMPDIR` is the fixture's own, not the product's

On macOS `$TMPDIR` is `/var/folders/…`, a symlink to `/private/var/…`. The
seatbelt profile is built from the lexical path, so `bash`'s shell-init `getcwd`
walk up the *resolved* parents is refused and every command prints

> `shell-init: error retrieving current directory: getcwd: cannot access parent
> directories: Operation not permitted`

to stderr while still exiting 0 with correct stdout. Re-running the same
scenario with `QA_ROOT` on a non-symlinked path gives an empty stderr and the
same 7/7, which is why this is recorded as an artefact of where the fixture puts
its scratch HOME rather than as a defect: a real `~/.aleph` is not behind a
symlinked prefix. If you ever see it outside `$TMPDIR`, it is a different bug.

### Why this fixture asserts a control first

Its first version did not, and the first run was unreadable: the background job
came back "failed with exit code -1" and there was no way to tell *the
background path is broken* from *bash cannot run here at all*. Every plan now
opens with a foreground `bash` probe in the same process, and the driver refuses
to evaluate any announce claim until that probe's output has reached the model.
On failure it prints the diagnosis above rather than a bare `[FAIL]`.

Two more traps this scenario paid for:

**`session_events.session_id` is not the `session_key` `chat.send` returns.**
The column holds a serialized `SessionId` JSON blob
(`{"type":"main","agent_id":"main",...}`); the RPC returns `agent:main:main:s1`.
Scoping `SessionLog` by the latter matches nothing, so every `wait_for` times
out reporting "the run never finished" about a run that finished in 80 ms.

**"The last user message" is never the announce.** The harness appends a
`<system-reminder>` as its own user message, so the newest user text is that
reminder on every single turn. The first oracle read it and reported
`announce=no` for a request that was carrying the announce three messages up.
Membership questions go to the whole request, not to one message.


## `channels` — the only end-to-end evidence that a channel *works*

`feishu` got a factory on 2026-08-18 and became configurable end to end. The
the original evidence was a manual keyboard navigation checklist, and that
line's first version asserted the wrong thing: it looked for a
`Failed to create channel` message which that code path never prints, on a
stream (stdout) it never reaches. Nobody could have noticed — a paragraph a
human is asked to read and obey has no failure mode that announces itself.

This fixture is that item, made executable, and it is deeper than the item was:

* **Construction.** `feishu`, `line` and `qq` each appear as
  `Registered channel: <id> (<type>)`.
* **The control.** `[channels.msteams]` is configured too, and must be dropped
  by `resolved_channels()` **with a named warning**. Without it the three
  assertions above prove nothing: an empty log and a probe pointed at the
  wrong stream look identical. (That is exactly how the original item failed.)
* **The flat QQ spelling.** `[channels.qq]` is written the way the Panel card
  writes it — flat, no `accounts` array — so `QQConfig::from_wire` is exercised
  on the real boot path. It has no mock, so `start()` must fail; the assertion
  is on *where*: an auth failure means the config parsed, a config error would
  mean the spelling was rejected.
* **`start()` against a real socket.** `FeishuConfig.domain` takes an arbitrary
  URL, so `mock_lark.py` stands in for the Open Platform and the channel runs
  its real startup: fetch an app access token, fetch bot info, latch the bot's
  open_id, spawn the refresher, bring up the webhook server. Every request is
  recorded, so the assertions read what the channel *sent*, not what it logged.
* **The whole loop.** A signed `im.message.receive_v1` event is POSTed to the
  channel's own webhook; the reply must come back out through the real Feishu
  send path as `POST /open-apis/im/v1/messages`, addressed to the chat the
  event came from.

### What its first two runs found

Both were green everywhere else — 16k unit tests, both reconciliation suites.

1. **feishu was not constructed at all.** `validate()` demands an `encrypt_key`
   in webhook mode. That one was the fixture's own config bug, but it is worth
   keeping in mind that the failure surfaced as a channel silently missing from
   a list, not as an error anyone would see.
2. **`require_mention = false` was ignored.** The router decides with
   `ChannelConfig::default()` for any channel with no
   `From<&*Config> for ChannelConfig` bridge, so five policy fields the Feishu
   card collects died between the form and the decider. Fixing it uncovered a
   third: the gating arms parse the *raw* config block, and the vault migration
   removes `bot_token` / `app_secret` from it — so **Telegram's bridge had been
   dead since that migration landed**, reverting to the very default it exists
   to prevent, with one `warn` and nothing red. Both arms now take their config
   from one shared `gating_config` closure.

3. **The streaming emitter had never been reachable.** Falsifying the
   "shared client" assertion produced *no change* — which was the finding.
   `try_create_feishu_emitter` rebuilds `FeishuConfig` from `Config.channels`,
   hits the same missing `app_secret`, and returns `None` through an `.ok()?`
   that says nothing at all. The reply still goes out (plain `ReplyEmitter` →
   channel → `MessageOps`), so the symptom is zero. The fixture now asserts a
   `POST /open-apis/cardkit/v1/cards`, which only happens when the emitter
   exists.

   The methodological half is worth more than the bug: **when a mutation does
   not turn a guard red, suspect your model of the code before you suspect the
   guard.** The mutation could not reach the line it targeted.

### Why webhook mode

It is the mode that can be driven from localhost. Note that the Panel's Feishu
card cannot produce it — the card offers no `connection_mode` or `webhook_*`
field — so a Panel-configured feishu is always the websocket mode, which this
fixture does not cover.

## Why a mock provider rather than a real one

The scenarios are about **timing**, and a real provider will not tell you when
an assistant turn commits or hold a run open on request. `mock_anthropic.py`
scripts both. Its `api_key` is inlined in the QA config, which works because
`ProviderConfig.api_key` is `skip_serializing` but still *deserializes* — so
the QA server never opens the real `secrets.vault`, and a run costs nothing and
reaches no network.

## What a scenario has to carry to be worth running

**A control group, in the same process.** Every "X is absent while planning"
claim is satisfied just as well by "X was never offered in this session mode at
all", and the fixture cannot tell those apart from the inside. So
`plan_handoff` opens every plan with one ordinary turn at `exec_tier: "full"`
and reads the planning claims against it. (2026-08 wording, kept for the
principle: the old `plan_phase` design hid tools — 179 offered to the control,
51 to the planning turn. Since the 2026-11-26 revival, `ExecTier::Plan` keeps
the tools listed and refuses mutating calls at dispatch, so the control now
proves the refusal comes from plan mode and not from a tool that was never
there.) Without the control the whole scenario is a tautology with a green
verdict.

**Evidence the code under test cannot fake.** `mock_plan.py` records the
`tools[]` array of every request. That array is assembled by the real server
and is the only place the "hide the tool / rebuild the surface after the latch
lifts" half of the floor is observable at all — a unit test can assert about
`PlanPhase::hides` and about `cache_generation`, but not that the two meet on a
live run.

**A claim about wording, not just about effect.** Refusals reach the model as
prose. `plan_handoff` asserts on the tool_result text, which is how it caught
the one real defect this fixture has found so far — see below.

## Traps — each of these cost a debugging session

**A scratch dir under `$TMPDIR` cannot test a path restriction.** `QA_ROOT` is a
`mktemp -d`, so anything the fixture writes there is *inside* the OS temp
directory — exactly the region chrome-devtools-mcp's path guard permits. An
upload from `QA_ROOT` therefore passes whether the guard is armed or inert, and
proves nothing either way. `existing` plants its payload under `target/` instead
and asserts the file really is outside `tempfile.gettempdir()` before using it.

**Element names are not portable between the drivers.** A plain
`<div aria-label="Drag source">` is `Drag source` in playwright-cli's tree and
`StaticText "DRAGSRC"` in chrome-devtools-mcp's, which prunes the label off a
non-interactive node and keeps the text. A fixture that knew only one of them
reported "this control is not addressable" for an element that was right there
— a fixture bug wearing a product bug's costume. `ref_for_any` takes both names.

**The session log is the clock, not the wall.** `count_pending_steering` reads
the session event log, so anything paced by `time.sleep` is paced by something
the code under test cannot see. `assistant_message` landing in the DB is *not*
the same event as a provider call, and in practice the first one arrived ~30 s
into a run. The first version of the Round-9 driver sent both steers inside the
window where the log still held no assistant turn (`pending == 0`), so it never
reached the backpressure branch at all — and it looked perfectly healthy doing
it, because both messages *were* accepted. Wait on
`SessionLog.wait_for("assistant_message", ...)`, never on a duration.

**Build before redirecting `HOME`, not after.** cargo's registry, git cache and
rustup toolchain all live under the real `HOME`; a build launched with the
scratch one silently degrades into a full network fetch and then times out
("curl failed ... Timeout was reached"). `run.sh` keeps `REAL_HOME` for exactly
this. The signature of getting it wrong is a `.rustup/toolchains/` tree
appearing inside your scratch dir.

**The redirect itself is `qa/lib/scratch_home.sh::qa_redirect_home`, and it
pins `RUSTUP_HOME`/`CARGO_HOME` as well.** The paragraph above was true and
still insufficient, which is the interesting part: it names the exact signature
(`.rustup/toolchains/` inside the scratch dir) and the fixtures all guarded
their own cargo lines correctly — every `HOME="$REAL_HOME" cargo …` call site
right — and the leak happened anyway, three times, 1.3 GB each. A
per-invocation guard covers the line it is written on; `export HOME=` stays in
force for the whole process, so any *other* rustup-shimmed command (a drive
script, a `bash`-tool call a scenario makes the agent run, a command typed into
a shell that inherited the export) re-bootstraps the toolchain. The fix is
environment-level and lives in the same function as the redirect that creates
the hazard, so a fixture cannot take the isolation without the protection:

```bash
. "$HERE/../lib/scratch_home.sh"
qa_redirect_home "$QA_ROOT"      # exports HOME, ALEPH_HOME, RUSTUP_HOME, CARGO_HOME
```

`tests/qa_fixture_hygiene.rs` enforces it, deriving the fixture list by walking
`qa/` rather than from a list in the test — a newly added fixture that
hand-rolls `export HOME=` is named on its first run. There is no allowlist:
obeying the rule is free, and an allowlist would be a second source of truth
about who may hand-roll a scratch home. A per-command `HOME=… cmd` prefix is
still fine once the pins are in the environment (`browser_managed` needs two,
for a playwright-cli whose session store is HOME-scoped); only the
process-wide `export HOME=` is refused.

**The frame envelope has exactly one reader: `qa/lib/ws.mjs::normalizeFrame`.**
Four Node drivers each held a byte-identical copy of it, and what had already
decayed was the *comment*: one carried the three-shape list plus the incident it
cost, one a two-line abbreviation with both dropped, two nothing at all — a copy
born as a weakened version of another. The full prose now lives on the shared
function, which names `src/gateway/server/handler.rs::extract_topic_and_data` as
the producer-side owner it mirrors, so the two surviving representations are
*linked*, not merely fewer. `node --test qa/lib/ws.test.mjs` pins all three
shapes plus a counter of the frames that yielded NO topic, and every fixture
assertion that reports a missing frame prints its tap through `frameDigest`,
which renders that count — so a fifth server envelope reads as `unclassified: N`
in the fixture output instead of as the product-shaped lie ("no frame arrived").
Deliberately **not** shared: the `Conn` classes around it — their pending maps,
`attempt()` return shapes and poll budgets differ per fixture, and lifting those
would change what each one asserts. Deliberately **no** `qa/lib/ws.py`: the
Python fixtures as a family read only the single-shape `stream.*` JSON-RPC
notifications and never observe a bus `event` frame at all, so a future Python
fixture that needs a topic must port `normalizeFrame` first.

**Debug builds need `RUST_MIN_STACK=268435456` (256 MB).** The 32 MB floor in
`main.rs::worker_stack_size` is not enough for a debug-built agent run with
tools; it aborts with `tokio-rt-worker has overflowed its stack`. `run.sh`
exports it. Release builds do not need it.

**A stale build-script cache can break the link step** with a path into a
worktree you deleted (`build.rs` bakes `{manifest_dir}` into link args, and
each feature combination caches its own fingerprint). Cure: `touch build.rs`.
Note that `cargo build --bin aleph-server` succeeding does **not** mean
`--features test-helpers` will link — different features, different cache entry.

**A config section name copied off a unit test is not the section name.**
`config/types/general.rs` has a doc test that deserializes `[browser.policy]`
straight into `GeneralConfig`, but a *generated* config nests everything under
`[general]`. The first `browser_managed` patcher wrote `[browser.*]`, which is a
table nothing reads — so `block_private` stayed `true` and the browser was
refused the fixture's own page on 127.0.0.1. Read a generated config, not a
unit test's fixture.

**An oracle that shells out needs the real PATH.** `playwright-cli` is a node
script. The first version of the fixture's `playwright-cli list` oracle passed a
hand-made `PATH` without `node`, so it returned `env: node: No such file or
directory` — which does not contain `status: open` and therefore *passed* the
"no session is open" check. An oracle that cannot run is not an oracle that
says no.

**A control group can pass for the wrong reason.** The same fixture's control
("a non-launching verb must not open a browser") sent `{"action": "goto", "url":
...}` when `NavigateAction` is externally tagged (`{"goto": {"url": ...}}`). The
call was refused — for failing deserialization — and the control went green
having proven nothing about browsers. Assert the *reason* a control was
refused, not just that it was.

**An absence claim is a vacuous pass unless it is paired with presence.**
"the server's cwd has no `.playwright-cli/` litter" is also satisfied by a CLI
that wrote nothing at all, i.e. by a browser that never rendered. The claim only
means something next to "…and the snapshots did land under `~/.aleph` instead".

**A detail string computed before the check will lie on a pass.** The same
assertion first printed `[PASS] … — found /…/.playwright-cli` because the
detail was formatted unconditionally. A reader scanning the log cannot tell that
apart from a failure — build the detail from what was actually observed.

**Server logs are not on stdout when stdout is not a TTY.** They go to
`$ALEPH_HOME/logs/aleph-server.log.<date>`; the redirected stdout holds only the
startup banner. "No output" is not "nothing happened".

**`ALEPH_HOME` points at the `.aleph` directory itself**, not its parent. Off by
one level and you silently build a whole empty state tree, and every assertion
that reads it passes vacuously.

**`$REPO/target` may not exist.** This repo resolves a shared target directory,
so a build launched from a git worktree lands in the MAIN checkout's tree.
`busy_input/run.sh` hardcodes `$REPO/target` and works only because it has
always been run from the main checkout; `plan_handoff/run.sh` asks
`cargo metadata` instead. The failure is loud (`no binary at …`), which is the
only reason it is a trap and not a bug.

**A generated config already contains
`[policies.tool_permissions.overrides]`** — an empty table. Appending your own
copy of that header produces `duplicate key 'overrides'` and the server refuses
to boot. It refuses correctly, but it prints its startup banner *first*, showing
the DEFAULT gateway port, so the symptom reads as "it came up on the wrong
port". `plan_handoff/add_overrides.py` inserts into the existing table.

**`file_ops list` with `path: "."` fails** (`Directory not found: .`) — a run's
tool calls do not resolve relative paths against the repo. That failure is a
call that got *past* every gate, so a scenario asserting "the floor admitted it"
must assert on the absence of the floor's refusal, not on the tool succeeding.
Asserting success is asserting something the claim never said.

## What each scenario has actually proved on real hardware

Last run 2026-08-11, debug build, mock provider, isolated HOME.

| Scenario | Result | The evidence, not the verdict |
|---|---|---|
| `burst-drain` | PASS | Steer #2 parked at `pending burst at cap; deferring to busy-queue backpressure, pending=1, cap=1`, then `injected user message into running loop` **6 ms** after the draining `assistant_message` committed, with the run still alive. The fallback tick was 600 s, so 6 ms can only be the drain edge. |
| `interrupt` | PASS | `busy-input interrupt: cancelled running sibling and any delegated children`, and `run_finished{outcome: cancelled}` for the run that predated the arrival. The mode travelled config → `ChannelConfig` → run metadata → engine busy branch. |
| `queue` | PASS | Zero cancellations, and `session busy; message queued for FIFO delivery, ticket=2` — proving the arrival was *queued*, not dropped. (Check that log line: "no cancellation" alone would also be satisfied by silently discarding the message.) |

Last run 2026-11-26, debug build, mock provider, isolated HOME, against the
revived fixture (`ExecTier::Plan` + `scratchpad{request_approval}`). Receipt:
`docs/superpowers/runs/2026-11-26-harness-e2e-wiring-receipt.md`.

| Scenario | Result | The evidence, not the verdict |
|---|---|---|
| `handoff` | PASS | Control run lists `file_write`. While planning, `file_write` stays listed and is refused with `GateRule::PlanMode`'s sentence (`This conversation is PLANNING`; the gate id `plan_mode` is not model-facing). `request_approval` shows up in `clarification.pending` as question `plan_approval`; `reply=approved` → the model reads `Plan approved`, and the same run's next `file_write` writes the file. Session tier leaves `plan`. |
| `deny` | PASS | `reply=rejected` → `Plan rejected`; `file_write` still listed and still refused; tier still `plan`. |
| `floor` | PASS | Config `bash = "allow"`, `file_write = "allow"`: `bash` still refused by plan mode; `file_ops list` admitted, `file_ops delete` refused; tier still `plan`. |
| all three | PASS | `chat.send` carrying the removed `plan_phase` field is refused with `-32602` (defect D2 of that round: it used to be silently accepted and start an ordinary run). |

Historical, the removed `plan_phase` design — last run 2026-08-12:

| Scenario | Result | The evidence, not the verdict |
|---|---|---|
| `handoff` | PASS (13/13) | Control turn: 179 tools, `file_write` and `bash` both present. Planning turns: 51 tools, neither present. The card carried `allowed_decisions=["allow-once","deny"]` — no standing grant even though the connection was operator — and its text named the plan, not the scratchpad. After `allow-once`, **the very next turn of the same run** was offered 179 tools again and the `file_write` returned `Wrote 17 bytes to …`. `sessions.list` then reported `plan_phase: "building"`. |
| `deny` | PASS (7/7) | Same card, answered `deny`. The tool result was `The user did not approve running 'scratchpad' (Denied)`, the next turn was still 51 tools, the `file_write` after it was still refused by the floor, and the session still read `plan_phase: "planning"`. A declined plan is not a lifted latch. |
| `floor` | PASS (8/8) | Config carried `[policies.tool_permissions.overrides] bash = "allow"`, `file_write = "allow"`, session ran at `exec_tier: "full"` — the two things that beat the tier, and neither put either tool back in the 51-tool surface. `bash` refused by the floor. Same turn sequence: `file_ops list` admitted, `file_ops delete` refused — the argument-aware half, on one tool, on real hardware. |

### The defect this fixture found (2026-08, removed `plan_phase` design)

Historical: `GateRule::PlanFloor` and its pinning test no longer exist; plan mode
is now `ExecTier::Plan`, refused by `GateRule::PlanMode`
(`src/tools/scoped/gate_chain.rs`). The lesson below still holds.

`handoff` failed its first run on one claim, and the claim it failed was about
*wording*: a `file_write` that reached dispatch anyway came back as

> `file_write` is denied by `default` in the merged tool permission policy
> (`[policies.tool_permissions]`, global → agent → channel, most restrictive wins).

The effect was right and every word of the explanation was invented. No policy
entry decided it — the read-only floor did — and the knob the sentence names
would not have changed the outcome, while the one action that would
(`request_build`) went unmentioned. The floor resolves a hidden tool to `Deny`
at the chokepoint, an explicit policy entry produces the same `Deny`, and the
consumer downstream had exactly one story to tell about both. Fixed by
`GateRule::PlanFloor` + the attribution fork in `deny_rule`; pinned by
`gate_chain::tests::a_floor_deny_names_the_floor_and_not_the_policy` (proven RED).

Worth noting *why* only a live run could find it: the code comment at that gate
asserted these calls "never reach here at all — they are absent from the
surface". Absent from the surface is not unreachable, and a real model proved it
in the first minute.

## Pairing is not optional

Generic channels are hardcoded to `DmPolicy::Pairing` — the flat-key
`ChannelPolicyConfig` parsed for non-Telegram/iMessage channels carries only
`permission_level`, `default_workspace`, `busy_input_mode` and
`tool_permissions`, so `dm_policy` and `allow_from` keep their defaults whatever
you write in the config. The first message from a new sender therefore always
returns `Permission denied: Pairing required`. `drive_channel_busy.py` performs
the real operator handshake (`channel.pairing.list` → `channel.pairing.approve`)
rather than working around the gate.

## The coalescer is a floor on inter-arrival time

`gateway::coalescer` sits in front of the busy lane with an 800 ms debounce and a
200 ms early flush, so two messages from one conversation cannot reach the engine
closer together than that. Bursts sent faster arrive as ONE merged message —
which is why `--spacing` defaults to 1.2 s.

The consequence is worth knowing before designing a scenario: the tight burst
that Round-8 ① is about (interrupts arriving faster than a run can be admitted)
is **not reachable from a channel surface**. Each channel-borne interrupt targets
a run that genuinely was already going, so cancelling it is correct behaviour.
That case stays unit-covered by
`steering::tests::a_burst_of_interrupts_does_not_eat_itself`. The observed run
was 2 cancellations for 3 arrivals at 1.2 s spacing.

## Why `leftovers` configures roots it could have left unset

`[agents.defaults] agents_root / workspace_root` are the two keys whose bug is
invisible on any install that does not set them: unset, provisioning and the
resolver both fall back to `$ALEPH_HOME/agents`, agree for the uninteresting
reason, and the divergence only appears on a relocated layout. So the scenario
sets both — to roots outside `$ALEPH_HOME`, not merely elsewhere inside it, so
a sloppy `starts_with($ALEPH_HOME)` check could not pass by accident.

Two of its claims are deliberately **gated on the create having happened**. A
refusal leaves the default layout empty too, so `nothing was provisioned into
the default layout` is a vacuous green whenever the tool did not run — which is
exactly what the first draft of this scenario reported before
`ALEPH_GATEWAY_TOOLS_ALLOW` let `agent_create` past the `tools.invoke`
transport floor.

The hooks half drives `hooks.add` / `hooks.reload` rather than the
`hooks_manage` tool: the tool's `add` raises an approval this surface has no
transport for (correct behaviour, and not the thing under test), while
`hooks.add` is the writer that used to resolve its own home-rooted path while
`load_user_hooks` read `ALEPH_HOME`.

## Known wiring quirk the channel scenarios work around

`register_plain_channel!`'s generated creator takes `_config: ChannelConfig` and
**discards it**; every such factory then hardcodes its runtime channel id to the
channel *type* (`WebhookChannel::new("webhook", …)`, `DiscordChannel::new("discord", …)`,
and so on). Meanwhile `subsystems.rs` registers the per-channel policy under the
configured **instance id**. The two only agree when the instance is named after
its type, so `patch_config.py` defaults `--channel-id webhook`. Pass a different
one to reproduce the divergence: the policy block (`busy_input_mode`,
`permission_level`, `tool_permissions`, `default_workspace`, `slash_access`)
silently does nothing.

Related: `Config.channels` is a **map keyed by instance id**
(`[channels.webhook]`), not an array of tables. The `[[channels]] id = "webhook"`
form shown in `webhook/mod.rs`'s own module doc does not parse — the server
refuses to boot with `invalid type: sequence, expected a map`.

## Known gap: tab identity does not survive a re-attach

**Status update (2026-09-26, gap partially CLOSED):** the fixture now ASSERTS
the identity half (the second half of this section's (b) below): step 6a of
`browser_managed/attach` records the active tab's (id, url) before the CLI's
out-of-band `close`, and step 7 requires the re-attached session to still list
a tab answering the SAME url — identity **by address**, because the listing's
ids are positional and the swap the original measurement below records was
reproduced twice on 2026-09-26 (the marker page came back as id "1" in one
run and id "0" in the next, so "same id still listed" would assert nothing).
Falsified: comparing against a tampered url goes red. What is measured and
STILL open: the **active VERDICT does not survive a playwright-cli re-attach**
— measured 2026-09-26 on this fixture (Chrome 151, playwright-cli 0.1.21):
before `close` the opened page's tab is active; after the re-attach the
listing marks the launch-argv `about:blank` tab active and the post-re-attach
snapshot lands on `about:blank`. That half is the plan-2 fix named below (the
manager's persistent registry consulted at re-attach time, one layer above
`playwright_cli.rs`), and `drive_attach.py` logs it as `[KNOWN]` rather than
asserting it — asserting it today would be a standing red, which trains
readers to scroll past red.

**Status update (2026-11-19, severed-wire audit):** the identity half of
`TabRegistry` was CUT. `resolve_identity` had no production caller — only
tests — and its private state (`record_death` / `dead_targets`) was read by
nothing else; the liveness answer the verbs actually consult is the engine's
own `TabTable.dead` (`EngineHandle::ensure_tab` answers `TabGone` from
there). The registry keeps the URL half (`record_url` / `last_url`), which the
ref precheck reads for the URL-drift verdict. **What is still NOT done, and
stays a registered gap rather than a claim:** the cross-re-attach tab
identity — "is the tab I mean still the tab I mean" — is still open, and on
the playwright-cli path an identity can never be ruled `TabGone` at all
(FL §3.12 第四轮 ③). The status update below records the round-1 B3 state
that the audit removed.
**Status update (2026-09-24, round-1 B3):** the registry this section said was
needed now exists — `TabRegistry`'s identity half (`record_identity` /
`resolve_identity`, targetId-first, structured `TabGone`), recorded at every
discovery point on the cdp backend and by the manager's reap sweep for the old
drivers (FL §3.12 第四轮 ③). What is still NOT done, and stays a registered
gap rather than a claim: (a) the old drivers' sweep records carry
`target_id: None`, so on the playwright-cli path this fixture exercises an
identity can never be ruled `TabGone` — the registry narrows the guess, it
does not close it there; ~~(b) **no QA fixture asserts any of it**~~ — closed
2026-09-26, see the status update above.
The original measurement below stays as the record of WHY row order cannot
answer this question.

`browser_managed/attach` drives Aleph through `close` (a DISCONNECT under
`attach --cdp` — Chrome and its tabs survive) and back through a re-attach that
`playwright_cli.rs`'s `run` performs when `LaunchPolicy::Refuse` gets
`NoSession` and the browser is still alive (Piece 4, `59dc20cce`). That
re-attach reaches the SAME OS process — `attach`'s claim `"a later tool call
re-attaches to the SAME browser process (not a relaunch)"` asserts exactly
that, and it is green.

What it does not assert, on purpose, is that the re-attached session finds the
SAME tab it had before. Measured with a real Chrome and a real marker page:
the fresh `attach --cdp` session's own `(current)`/listing-order idea of which
tab is active is **not** inherited from before the disconnect, and the CLI's
tab-listing order was observed to differ between the first attach and the
re-attach in the same run — the original `about:blank` (always present, from
`ChromiumLaunchSpec::argv`) and the profile's actual page traded places. So
"pick whichever tab the CLI calls current" is neither reliably right nor
reliably wrong; a candidate fix — select the LAST-listed tab, the fallback
`tab_registry::active_tab`'s own doc endorses for a listing with no marker —
was implemented, run against this exact repro, and picked the WRONG tab. That
doc now carries this as a known exception.

Fixing this needs Aleph's OWN persistent record of which tab a profile was
last using (`ProfileManager::tab_registry`, in `manager.rs`) consulted at
re-attach time — one layer above `playwright_cli.rs`, where the re-attach
itself lives. Not attempted here: it is a real design question for the
live-view round (plan 2), whose entire premise is a human and an agent
sharing one browser, and reaching for it from inside this fix would have
widened a narrowly-scoped change into that question. Tracked in
`docs/reference/FEATURE_LOCATOR.md` §3.12 (附录 D.9.19).

---

## 每个装置在证明什么（由根 `CLAUDE.md` 子系统路由表迁入，2026-08-30）

根 `CLAUDE.md` 的路由表现在只写「改 X 前跑 `qa/Y/run.sh`」。**为什么非真机不可、以及每个阶段
挡的是哪一类假绿**，母本在这里。判据全文见 [FEATURE_LOCATOR 附录 E](../docs/reference/FEATURE_LOCATOR.md)。

- **`file_search`** — 改 walk / 上限 / deny 绑定前跑 `{floor,page,reach,steer}`。`floor` 证明
  `[sandbox] deny_read_globs` **从配置文件**绑住 `grep` 与 `find`，且 `no_ignore` 掀不掉它——单测把
  `denied_paths` 手递进去，证明的是**谓词**不是**接线**。`reach`/`steer` 读 mock provider 的 request log，
  那是「模型收到了什么」唯一的 oracle。耗时与峰值堆另用 `cargo bench --bench file_search_scan`
  （`ALEPH_BENCH_ROOT` 可指向任意树）。
- **`channels`** — 改 `interfaces/<channel>/` 或通道接线前跑。三阶段：
  - `reach` — 三个通道**真被构造**（msteams 作对照组）· qq 扁平拼法过了配置解析 · feishu `start()` 对
    mock Lark 真拨号 · webhook 事件 → agent 回合 → 回复打回 `im/v1/messages`。
  - `errors` — 旧版 `400 + 99991400` 限频被重试且退避读 `x-ogw-ratelimit-reset` · `403` 报状态码且不重试 ·
    无限频码的 `400` 是终态。
  - `approval` — 通道腿的「通知 + 永久等待」：卡带无过期哨兵**且该键真在 wire 上**（否则断言恒真）·
    真发到 Feishu · **过了旧的 120 s 死线仍在 pending** · `/approve` 文本回复仍能结掉一张已超死线的卡。
    ⚠️ **自带一次 reboot**：`policies` 是 `ReloadImpact::Restart`，运行时 patch 会被保存并忽略，
    而那会让这一阶段对着一道**从未武装的闸**作断言。
- **`session_order`** — 改转录顺序、删除边界或任一 idle sweep 前跑。两个 backend 各驱动同一段对话，
  停机后把戳改成**降序**再重读——**生产数据上两序恒合，所以不打乱就等于没测**。断言：服务序不变 ·
  `session.truncate` 真的到达数据库 · 它留下的是**头部** · 两个 backend 销毁同一批行。
- **`thread_continuity`** — 改会话旋钮、`sessions.patch`、scratchpad 清单、busy-input 合流或子代理
  fork 前跑 `{reopen,checklist,two_clients,fork}`（2026-11-26 新建）。四个阶段都读 mock 的 request log：
  「重开后设置还在」只看 `chat.history` 会被一份**没被下一次运行用上**的快照骗过。
  - `reopen`（F1）— `sessions.patch` 设 mode/exec_tier/think_level，`select_model` 钉模型；重启前后
    `chat.history.session` 与 `session.usage` 逐项相等，**且**重启后新运行的 `RunStarted` 信封与
    provider 请求真的带着这些设置（对照组：未 patch 的请求 `thinking=None`）。
  - `checklist`（F2）— 有未勾项时收尾被 `ScratchpadGoalVerifier` 拒；每次 `tool_end` 带清单快照；
    重启后清单仍在；`clear` 后 `run_complete.summary.plan` 为空（不留旧清单）。
  - `two_clients`（F8）— 两个 WebSocket 同一 session 同时发同样文字：两条都进转录、事件 seq 无洞、
    无错误帧；被并入的 `chat.send` id 收到 `stream.run_joined`（指向它并入的运行）而不是永远等不到终止帧。
  - `fork`（F7）— 同一轮的 fork 兄弟发给模型的 system + 消息前缀完全一致、以 assistant 结尾、无悬空
    tool_use；后一轮 fork 是严格延长；isolated 子代理看不到父会话标记。比的是解析后的 JSON，**不是**真实
    缓存命中率。
- **`human_gate`** — 改 `src/clarification/`、`ask_user` 或通道回复匹配后，跑 `{ask,cancel,text,unattended,stale}`。
  `ask` 先拒绝含重复下标的整批提交而不推进，再核对模型实际收到的多选下标、值与字面文本 `"1"`；
  `cancel` 先答第一题再取消，模型只收到 `cancelled`，没有部分答案；`stale` 重发已结束的请求后返回
  `status: stale`，且没有新增模型工具结果。`text` 走 webhook 逐题作答，中间不增加 provider 请求；
  `unattended` 用 `cron.run` 验证无人可问时立即拒绝且 pending 为空。`run.sh` 为此启用 cron 并将检查间隔设为 1 秒。
  / Gateway QA checks actual provider tool results, not only RPC acknowledgements: atomic typed submission,
  cancellation without partial answers, and stale rejection. It also covers sequential webhook text and immediate
  refusal in unattended runs. It does not exercise a browser, TUI, or third-party channel adapter.
- **TSX Panel `ask_user`** — `just panel-tsx-test` 覆盖预览独立于选择、原样自填、敏感答案遮蔽、请求推进、取消及重连。读取失败后对账到空快照应清除错误卡。写入未确认、随后的读取失败再恢复时，应保留写入提示和复核草稿，且只发出原写入一次。用 `just panel-tsx-bundle` 和 `just panel-tsx-web` 构建两端。Web 验收将 `panel_web_dir` 指向 `interfaces/panel/out-web/Aleph Panel`（含 `index.html`），用隔离 Gateway 的 HTTPS `/v1/panel/` 打开问卷，以 mock provider 实际收到的工具结果核对选项下标和字面文本；断连期间从另一个客户端结束问卷，恢复连接后检查旧卡是否清除。
  / Run `just panel-tsx-test` for preview, exact custom text, secret review, cursor advancement, cancellation, and reconnect. An empty snapshot after a failed read should clear the error card. Recovery after an unconfirmed write and a failed read should preserve the write feedback and review draft, with exactly one write sent. Build both packages with `just panel-tsx-bundle` and `just panel-tsx-web`. Serve `interfaces/panel/out-web/Aleph Panel` (which contains `index.html`) through an isolated Gateway's HTTPS `/v1/panel/` and compare the selected indices and literal text in the mock provider's tool result. End a second questionnaire from another client while the browser is disconnected and confirm that reconnect clears the card.
  **2026-11-27 验收 / Verification:** NSH 桌面 bundle 与 Web 包均构建成功。Chrome 经真实 HTTPS Gateway 验证了宽屏提交与 390 px 视口预览、取消。工具收到 `[1, 0]` 和独立的文本 `1`，断线后重连读到空待答列表，未重发提交。
  / Both packages built. Chrome exercised submission at desktop width and preview and cancellation at a 390 px viewport against an HTTPS Gateway. The tool received `[1, 0]` and literal `1`. After reconnect the pending list was empty, with one resolve call from the original tab.
- **`browser_managed`** — 改 `src/browser/` 或 `src/builtin_tools/browser_tools/` 前跑。
  `{open,ambient,headed,tools,frames,reap,pdf,existing,exec-offload,attach}`——**每个动词都有效果断言**。
  **两条 driver 轴，别混淆**：① 场景本身覆盖 `managed`（playwright-cli）与 `existing_session`
  （chrome-devtools-mcp）两个 driver；② `ALEPH_QA_DRIVER=cdp` 把**默认 profile** 改走 Aleph 自己的
  CDP 客户端（`engine=chromium` 显式钉住，不跟产品默认走）。
  轴 ② 下**可跑的是 `open` `tools` `frames` `exec-offload`**；`ambient` `attach` `pdf` `existing`
  `headed` `reap` 会以 exit 64 **被拒绝并说明理由**——它们测的是 CLI、MCP server 或只有 Managed 臂的
  收割器，在 `cdp` 下会「通过但什么都没测」（判据 §2）。两个 driver 都绿的断言才是关于**页面**的；
  只在一个 driver 下成立的断言，会在另一个 driver 的词汇里**重述**而不是跳过。
  这份清单与 `run.sh` 里的 `CDP_RUNNABLE` / `CDP_REFUSED` 两个变量对应，而**脚本自己会在启动时检查
  `case` 臂里的每个场景都被这两个列表之一分类过**（否则 exit 78）——所以新增场景不会默默继承一条
  从没为它考虑过的 driver 轴。
  `attach` 证的是 Aleph 自己启动 Chrome、`playwright-cli` 只 `attach --cdp` 上去；已知缺口见下方
  "Known gap: tab identity does not survive a re-attach"。
  **改启动链（`engine/chromium` / `engine/process` / `chromium_resolve` / `playwright_launch` / `playwright_cli`）必须跑
  `attach`**——它是唯一证明「**Aleph 起的**浏览器」而不是「某个浏览器」的阶段。它用 `pgrep -f`，所以
  和这个目录里其它场景一样**只在 unix 上跑得动**；Windows 上它不是坏了，是没覆盖。
  ⚠️ **这套装置的绿有一部分是环境属性，不是代码属性。** 2026-09-05 的启动链翻转发货了一个
  `--use-mock-keychain` 缺失、因而**每个页面的第一次导航都永不派发**的 Chromium；整套装置之所以抓到它，
  纯属 `qa/lib/scratch_home.sh` 重定向 `HOME` 的副作用——**用真 HOME 跑，没修的 argv 0.62 s 就导航完了**
  （实测）。所以**去掉或收窄那个 HOME 重定向，整套装置会在缺陷完好无损的情况下变绿**。今天挡住这一类的
  是 `attach` 里那条 argv 断言（`--use-mock-keychain` 在场、且在 `extra_args` 之后）与
  `engine/chromium.rs` 的 `rposition` 单测，**不是任何场景自己的绿**。全文见
  `docs/reference/FEATURE_LOCATOR.md` §3.12 第七轮 ①③。
- **`mcp_face`** — 改 `src/gateway/mcp_face/` 或 `[mcp_server]` 前跑 `{handshake,tools,auth,list_changed,deny}`。
  单测把一个 stub 注册表推过路由器就能全绿；只有真机能证明**面被安装了**（slot 没装 = 404 且没有一处变红——
  `run.sh` 先 grep 启动横幅再驱动）、`expose` 真从 `config.toml` 读进来、真注册表的 schema 到达了
  `tools/list`、以及**出席探针读的是真连接表**。`deny` 阶段**刻意不开任何 WebSocket**——loopback 的 WS
  客户端本身就是一个 operator 面，开着它去断言「无人可批」等于断言一个没被武装的闸。`list_changed`
  验证插件切换经已安装的 `ProjectionHost` 改变同一条授权连接可见的工具目录，并触发入站 SSE。
  `mcp_provider` 的首轮发现阶段另行验证出站目录经同一规范投影触发通知。
  / `list_changed` verifies that the mounted projection publishes an authorized plugin catalog change to the live inbound SSE stream.
  The provider journey exercises the same projection after outbound discovery.
- **`browser_dual`** — 改 `src/browser/engine/`、`src/browser/cdp_backend/`、`src/browser/page_state/`
  或 `crates/aleph-cdp/` 前跑。阶段清单在本文件顶部的命令块与
  `qa/browser_dual/run.sh` 的头注释里（**不在这里再抄一份**）；每个阶段在证明什么、以及几条它**没有**
  证明的事，全文在本文件上方的 **`browser_dual` — the dual-engine stack against a real obscura** 一节。
  这里只留路由需要的那三句：
  - **它需要两个真二进制**，缺哪个都是 `exit 69` 而不是 0——一个 obscura（`ALEPH_QA_OBSCURA`，否则
    `~/.aleph/runtimes/obscura/<tag>/obscura`，否则 PATH——而 obscura 从不被放上 PATH，所以裸
    `command -v` 在一台经 Aleph 装过它的机器上什么都找不到），以及在 `open` / `reap` / `switch` 上一个
    Chrome（`ALEPH_QA_CHROME`）。`provision` 还需要**网络**，理由是产品的信任模型而不是疏忽（release
    元数据、因而 sha256，钉在 `api.github.com`，一个 loopback 的 `http.server` 供不出来）。
  - **`switch` 与 `reap` 的承重断言从 RPC 面一个字都看不见**：一次把旧引擎留着不关的切换，从每一个
    工具面角度看都和正确的那次一模一样（判据 §11）。两个阶段共用 `drive.py` 的
    `token_processes` / `main_processes` 问「这个引擎还活着吗」——**整 argv 词**比较、并剔掉浏览器自己的
    helper 进程，和 `argv_names_dir` 在被测代码里问的是同一个问法，不是第二个更松的问法。
  - 它和这个目录里其它用 `pgrep` 的场景一样**只在 unix 上跑得动**；而 **aarch64-windows 上根本没有
    obscura**（上游 release 只出五个平台），所以那里 doctor 如实报「此平台只有 chromium」。两处都是
    **没覆盖**，不是绿。
- **`btw_tui`** — 改 `/btw` 的到达顺序或退休面前先读 FEATURE_LOCATOR §4.14 的机制图，再跑 `{frames,promote}`。
- **`agents_viz`** — 改 `run.subagent_tree` 的产地 / relay / 可见性分类、`events.subscribe` 的过滤语义、
  执行清单三载体（`tool_call_completed` snapshot · `RunSummary.plan` · `chat.history.plan`）或 TUI/Panel
  的 tasks/agents 面板前跑 `claims`；改 Panel `/dashboard/subagents` 的渲染再跑 `panel` 并挂上浏览器。
  三个 socket 三种订阅形状，D5 是负向臂——少了它 D4 对「订阅才是载体」什么也证明不了。
- **NSH Panel** — 改 `interfaces/panel` 时使用 `qa/nsh_s2_shell`。Canvas 编辑、资源、冲突与同步采用 `canvas_loopback.py`，旧书签和设置效果采用 `tls_query_handoff.py`。
- **`terminal`** — 改 `src/gateway/pty/`、`shared/protocol/src/pty.rs` 或终端 Panel/TUI 视图前，先读 `docs/reference/TERMINAL_RUNTIME.md`；验证仍存在的 PTY spawn、list、attach、input、resize、screen 和 exit 行为。herdr/agent detection、runtime agent、observation tool、agent panel 和其 QA fixtures 已删除，不再有 `identify` / `wait` / `quiet` / `cwd` / `panel` 阶段。
- **`plugins`** — 改 `src/extension/`、`src/discovery/`、`src/gateway/execution_engine/slash_command_body/`
  或插件相关 handler 前跑。阶段清单在本文件顶部的命令块与 `qa/plugins/run.sh` 的头注释里（**不在这里再抄一份**）。
  下面只写 2026-09-27 加入的几个阶段各自挡的那一类假绿（**不写条数**——上一版写着「三行」而下面是四条）：
  - `command` — `/cmd` 的渲染体**只走 transient 通道**、从不落盘，所以 `chat.history` 在这里是**反向**断言
    （持久化的是原文），模型收到了什么只有 mock 的 request log 能答。未批准的 `` !`cmd` `` 的占位符
    **引用命令原文**，所以 fixture 让命令的输出 ≠ 原文——否则「没跑」和「跑了」读起来一样。
  - `exit2` — 批准绑定在 hook 触发时记下的 root 上，**手写 allowlist 不被承认**；所以先让 hook 未批准地
    触发一次（这次**就是对照组**：工具照跑、probe 内容到达模型），再走 `aleph-server hooks test` 批准，
    第二次才必须被挡。没有第一次，第二次的「probe 没到」可能只是 fixture 坏了。hook 的 stderr 不是它
    源码的子串（`printf 'QA_%s'`）——引用命令原文的消息冒充不了「stderr 到了」。**钉住而非认可**：不带
    `ALEPH_HOOK_ALLOW_SHELL_METACHARS=1` 时 `hooks test` 拒绝审查这个 CC 惯用写法，阶段先断言这次拒绝。
  - `subagent` — 受限命令派出的子 agent 只能看到受限视图。**必须带对照组**（普通回合派出的同一个 `coder`
    子 agent 看得到 `bash`）：没有对照，「子 agent 没有 `bash`」这条负断言会不会变红从未被证明过（判据 §2）。
    子回合按内容归属且必须晚于父回合入 log——上一个 run 还在跑的子 agent 会把请求写进下一段 log（首跑时
    正是这两条串味的请求让对照组误红）。
  - `cc-cache` — `$HOME` 是 scratch，所以 fixture **就是**服务端眼里的 `~/.claude`。「禁用」由三个面各自
    作证（命令列表、工具目录、**MCP 进程本身**是不是这个 daemon 的后代）——`commands_count: 1` 在禁用行上
    就已经是 1，行本身证明不了什么。模型的 enable 被拒（D-A），**两张脸都断言**：真实 agent 回合（request
    log）与 `tools.invoke`。「什么都没写」读两遍：`find -newer`（mtime）与整棵树的内容摘要（能看见保留
    mtime 的写和整棵树消失）。
- **`rooms_channel_bind`** — 把一个通道群会话绑到项目房间（`Real-machine QA for binding a channel
  group conversation to a project room.`，见其 `run.sh:2`）。改 `projects.channel.*` handler、绑定的
  CLI 面、Panel 的项目通道段或 `rescope_attribution` 前跑。它挡的那一类假绿写在自己的 header 里：
  这条链上的每一件事——handler、CLI、Panel 段、arm 2 的名册闸、`rescope_attribution`——此前**全部**
  只有编译期与单测证据，没有任何一件对活网关说过话。路由入口在 [GATEWAY.md](../docs/reference/GATEWAY.md)，
  不在根 `CLAUDE.md` 的路由表里。
- **`context_slim`** — 改 `src/providers/reasoning_replay.rs`、任一协议适配器的 reasoning / thinking
  出站、`result_processing` 的 offload 与 footer、`ctx_search`、`context.breakdown` 或 `events.subscribe`
  的 `except`、或 `[context_budget]` 的开关推导（`Config::effective_context_budget`）前跑 `{replay,carve,ingress,breakdown,optout,gate,firstparty}`。
  - **它怎么让一个本地 mock 站在第一方主机名后面**：Aleph 按**主机名**分类（`api.deepseek.com` =
    DeepSeek 原生、`api.anthropic.com` = 第一方、`127.0.0.1` 两者都不是），所以 `replay` `carve` 与
    `firstparty` 的 1P 臂把 `base_url` 写成 `http://api.<vendor>.com`，并以 `HTTP_PROXY` 指向 mock 启动
    server——reqwest 把 absolute-form 请求发给代理，mock 作答，**没有任何流量离开本机**。
  - `replay` — mock 执行 DeepSeek 文档里的规则：带 `tools` 的请求里任一早先的 assistant 消息缺
    `reasoning_content` 就 400。两轮对话各带一次工具调用；断言两个 run 都 **completed**（`run_finished`
    的存在不算——errored 的 run 也写它）、零次拒绝、第二轮的请求里每条 assistant 消息都带
    `reasoning_content`、且推理标记**只**出现在那个字段里。**破坏开关**：`REQUIRE_FIELD=reasoning_details`
    让 400 规则去查一个代码从不发送的字段，本阶段必须 FAIL（已实测）。
  - `carve` — 两个连接各跑一轮：对照连接订阅 `stream.*` **必须**收到 `stream.reasoning`（锚点——没有它，
    「被切掉的连接没收到」什么也证明不了），切出连接订阅 `stream.*` 减 `stream.reasoning`，其它
    `stream.*` 照常到达而推理帧一个不到。
  - `ingress` — 一个单进程的大输出命令（`awk` 打 9 万行，中间埋一行 needle）：模型收到的 tool_result
    是 persist 标记 + footer、正文留在盘上、footer 点名的工具都在该请求的工具表里、之后的请求都不带正文、
    `ctx_search` 从 persist 的原文里返回**段落正文**（needle 在内）。装置**不再重排 PATH**：server 继承
    调用者的 PATH，每个 arm 打印 `first bash on PATH`——是 `/opt/homebrew/bin/bash` 时，这次运行同时证明
    `bash` 工具在 Homebrew 在前时能跑（曾经每次 exit 71，修在 `utils::shell::locate_runnable`，见
    [SANDBOX.md](../docs/reference/SANDBOX.md)）。曾记在这里的「seatbelt 禁 fork ⇒ 复合命令 exit 71」
    是**同一个缺陷的误归因**：2026-09-26 把命令改成 `awk … | cat` 跑本阶段仍 PASS。
  - `breakdown` — 同一轮之后 `context.breakdown` 回 `messages.tool_results > 0`、`tool_output` 带
    `since_unix_ms` 并计到那次 Layer-2 offload。**本阶段不加任何 `[context_budget]`**：先断言生成的
    默认配置里没有这一段（前提），再证 `messages` 在——这是「缺段即开」在真机上的证据。
  - `optout` — 同一轮，配置里写 `[context_budget] enabled = false`：`messages` **缺席**，而
    `tool_output` 仍计到那次 offload（锚点——入口账不依赖预算，它在就说明这是一份真 breakdown，
    不是一份空回复）。
  - `gate` — 一个落在**单结果默认预算与旧默认之间**的结果（`awk` 打 2600 行，`QA_GATE_LINES` 可调）：
    现在被 offload（标记 + 找回 footer），在旧默认下它会原样进上下文。窗口的两端**不写在这里也不写在
    `drive.py` 里**——`drive.py` 从 `src/tools/result_processing.rs` 读
    `DEFAULT_RESULT_BUDGET_TOKENS` 与 `MAX_RESULT_BUDGET_TOKENS`（判据 §1：抄一份数就是第二份表述）。
    **先证前提再断言**：`context.breakdown` 的 `tool_output.produced_tokens` 是 `estimate_tokens_smart`
    对工具原始输出的估算——正是 ingress 拿去和单结果预算比的那一个数、那一个字符串（`ingress.rs` 的
    `before > limit`）——且 `calls == 1`，所以它就是这一次调用的量度；不在窗口内就 FAIL 并提示重调。
    实测 5834（`ab89b8b08` 上的 C2 重跑，2600 行）。**破坏开关**：`QA_GATE_LINES=1000`（实测 1994）让
    前提与 offload 两条都 FAIL（`d306cf9c9` 之后的树上实测）。
  - `firstparty` — 两次 boot。1P 臂（代理）：签名 thinking 被回放（锚点）、`tool_use.input` 里**没有**
    `reasoning_content` 副本、`server_context_editing = true`（裸 bool 写法，顺带证明它能解析）让
    `context_management.edits` 与 beta 头都在 wire 上、文件日志里**没有**「不生效」告警。custom 臂
    （`127.0.0.1`）：副本保留（U1 现状）、没有 `context_management` 也没有 beta、文件日志
    （`$ALEPH_HOME/logs/`，不是 stdout——stdout 只有 banner）里**有**那条告警——这条 `tracing::warn!`
    单测够不着（并行测试下的 WARN 捕获会漏），这里是它唯一的证据。
  - **它不覆盖**：真实厂商。mock 执行的是 DeepSeek 写在文档里的规则、按 Aleph 适配器读法编码的
    Anthropic wire，证不出厂商真的接受 Aleph 发的东西（U1：不做线上探测）。
- **`capability_hpre`** — 改 `src/capability/{descriptor,facade,backend,ownership,effect_claim}.rs`、
  capability slot 装载、`src/builtin_tools/` 暴露的 capability 工具名或
  MCP stdio 装载路径前跑 `{disabled,initial,replacement,ownership,delivery,source,close,negative,tls}`。
  真实 `aleph-server` 启起来 + disposable stdio MCP server，断言在 **consumer 边界**（provider request log 上的
  `tools[]` 列表与 disposable server 写入的 handler-effect receipt）而非日志：feature off 时 DIAG 名
  不在 `tools[]` 里、`initial` 投影的 marker 进入第一轮、replacement 把旧名换下新名、ownership 失效阻断同
  名复用、`close` 把已发 lease 收回；`tls` 是客户端证书拒接的负向臂。设计前提与全部断言来源在
  `docs/superpowers/plans/2026-10-07-capability-phase4-h-pre-runtime-mount.md`；fixture 自己的
  `run.sh:2-7` 写明它是 phase 4 h-pre 的诊断补充，**不在 `cargo test` 里**——本节的目的就是给它一个能被
  编辑者 grep 到的入口。

## `browser_live` — Panel browser workspace gates (real runner, fail-closed)
<!-- browser-live-docs:begin -->
Single source for what the viewer is and is not: [BROWSER_LIVE_VIEWER.md](../docs/reference/BROWSER_LIVE_VIEWER.md). This directory currently holds **two pure-Python, stdlib-only checks** (no network, no cargo, no server):

```bash
python qa/browser_live/check_memory.py --self-test   # memory gate fixtures (4294967296 boundary)
python qa/browser_live/check_memory.py               # real probe: exit 0 allow / 1 block / 2 error
python qa/browser_live/check_docs.py --self-test     # doc-check fixtures (RED/GREEN cases)
python qa/browser_live/check_docs.py                 # doc entry points + exact paths; exit 0 pass / 1 fail / 2 error
```

`check_docs.py` is fail-closed: it requires the marked `browser-live-docs` block in the seven entry files (`docs/reference/{FEATURE_LOCATOR,ARCHITECTURE,TOOL_SYSTEM,SESSION_KNOBS,SECURITY,DEVELOPMENT}.md` and this README), the shared boundary terms, every cited exact path to exist, and no un-negated production claim. It proves the documents point at real files; it does not prove the viewer works.

**`qa/browser_live/run.sh` is a real Playwright runner.** It requires a real Gateway-issued viewer URL and never creates a synthetic resource or grant. `stream`, `control-all-entries`, `standalone-same-target` and `grant-boundary` use `ALEPH_BROWSER_LIVE_VIEWER_URL`; `binding-switch` additionally requires `ALEPH_BROWSER_LIVE_SECOND_VIEWER_URL`; `managed-companion` requires `ALEPH_BROWSER_LIVE_MANAGED_VIEWER_URL`; `reap` requires `ALEPH_BROWSER_LIVE_REAP_VIEWER_URL`; `revoke-live`, `navigate-fence`, `target-destroy` and `ttl-expiry` use `ALEPH_BROWSER_LIVE_VIEWER_URL` plus `ALEPH_BROWSER_LIVE_SIGNAL_DIR` (the viewer test writes `<case>.ready` into that directory once a real frame is on screen; an **external driver** then performs the real Gateway-side action, and the viewer test itself holds no long-lived credential). Missing variables fail closed. Real run (Windows, only the LLM mocked; rerun on 2026-10-11 after rebuilding the server, see `docs/reports/verify-20261007/browser-live-final-run.md`): 8 of the 9 selectors exited 0; `managed-companion` exited 1 BLOCKED because no managed QA fixture/real issued URL exists, and Windows managed spawn is explicitly Unsupported because the sandbox wrapper cannot prove/reap the service PID. The production companion code and managed sandbox seam have unit/compile evidence only. Single-machine Windows evidence only. The URLs must come from the Gateway grant flow; the runner does not infer a target from a URL, profile or current tab. A selector is real-machine evidence only when its command exits 0.

**历史证据 / Historical evidence (2026-10-12):** The retired native IPC fixture exercised QA-owned-root + fake Gateway + in-memory backend only (`desktop/shell` `qa-owned-root`), see [native-ipc-qa-audit.md](../docs/reports/verify-20261007/native-ipc-qa-audit.md); it is not production OS-keyring, protected pairing, or full-Panel proof (仅限 QA 范围，非生产 OS keyring / protected pairing / 完整 Panel). Windows `src/sandbox/platforms/windows/managed_launch.rs` is contract-only; its production module was type-checked by `cargo check -p alephcore`, but its fake-API tests remain uncompiled and untested, with no production caller and no WFP / admin evidence; the runtime still returns `UnsupportedPolicy` and `managed-companion` stays BLOCKED (仅契约；生产模块已类型检查，但 fake-API 测试未编译未测试，无生产调用方 / WFP / admin 证据). No #48 / #53 completion and no #56 production completion is claimed.

- **共同边界 / Shared boundary**：Gateway 持有资源和授权，Provider 执行 CDP。Panel/TUI 仅做 I/O。必须显式配置有效的 `[gateway] browser_viewer_origin`。资源初始为 `Pending`，用户经 `browser.viewer.resource.decide` 执行 revision CAS 才能标记 `Safe`。 / The provider owns CDP. Gateway owns the grants. Panel/TUI are I/O only. The default is deny-only. Routes validate the exact binding, owner, generation, and document epoch. [Browser Provider](../docs/reference/BROWSER_PROVIDER.md)
<!-- browser-live-docs:end -->
