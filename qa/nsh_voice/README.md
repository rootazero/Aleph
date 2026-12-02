# T6 NSH Voice fixture / NSH Voice 联调夹具

The browser fixture drives Voice in the NSH Web Panel against a private `aleph-server`. It accepts an external NSH bundle or, with `--bundled`, the bundle shipped inside Core. The independent queue check exercises `/ws` directly.

浏览器夹具在私有 `aleph-server` 上操作 NSH Web Panel 的 Voice。可以传入外置 NSH 产物，也可以用 `--bundled` 验证 Core 内嵌的同一份产物。独立的队列检查直接使用 `/ws`。

## Run / 运行

Requires Python 3.11+ (Windows 3.13+ for private-directory ACLs), Node.js 20+, the repository Playwright dependency and a compatible installed Chromium, and FFmpeg with `libmp3lame`. `--chrome` or `ALEPH_BROWSER_LIVE_CHROME_PATH` can select an alternate executable as in S3. Supply known binaries, a bundled web directory with `index.html`, and a **new** output directory outside the checkout with an existing private parent. The runner records an optional `--nsh` asset hash only.

需要 Python 3.11+（Windows 因私有目录 ACL 需 3.13+）、Node.js 20+、仓库 Playwright 依赖及兼容的 Chromium、含 `libmp3lame` 的 FFmpeg。可用 `--chrome` 或 `ALEPH_BROWSER_LIVE_CHROME_PATH` 指定浏览器。提供已知可信的二进制、含 `index.html` 的 Web 产物目录，以及仓库外私有父目录下尚未创建的输出目录。可选的 `--nsh` 仅记录产物哈希。

```sh
python qa/nsh_voice/run.py --server "$SERVER" --panel-web "$PANEL_WEB" \
  --case success --clip short --warm 4 --output "$PRIVATE/short-01"
python qa/nsh_voice/run.py --server "$SERVER" --panel-web "$PANEL_WEB" \
  --case success --clip long --warm 4 --output "$PRIVATE/long-01"
python qa/nsh_voice/run.py --server "$SERVER" --panel-web "$PANEL_WEB" \
  --case limit --clip limit --output "$PRIVATE/limit"
# One fresh isolated run / fresh pairing per negative case:
for case in permission config-only cancel-stt cancel-chat disconnect; do
  python qa/nsh_voice/run.py --server "$SERVER" --panel-web "$PANEL_WEB" \
    --case "$case" --output "$PRIVATE/$case"
done
```

| Case / 步骤 | Required observations / 必需证据 |
|---|---|
| `success` | A fresh paired `/v1/ws` hello with `live_events`; no microphone on mount. One canonical WAV RPC → one STT reply → one `chat.send` with `voice_input: true`, `run_only: true`, and an idempotency key equal to the turn ID → exactly one run acceptance naming the Chat session, then that run’s terminal (both on the original hello socket) → one `voice.turn.synthesize` from the terminal's final text. Checks one nonempty Web Audio source start, natural `ended`, rearm, then user stop releases tracks. Ordinary Chat must still render through the same paired connection. The fixture checks exact Chat RPC/run counts and exact STT/TTS HTTP counts; it records all model HTTP calls, which may include auxiliary work. / 实际配对、挂载不采集、单次录音→识别→会话→终态→合成、播放源自然结束、重新监听、停止释放 track，普通 Chat 仍渲染。 |
| `permission` | Actual Chromium `getUserMedia` denial (`NotAllowedError`), no speech RPC, idle tracks. / 浏览器拒权、零语音 RPC、无活跃 track。 |
| `config-only` | Fixture configuration has TTS but no STT. The real Web Gateway reply is `not_configured`; no browser speech start, chat, or playback. / 配有 TTS、无 STT；Web Gateway 必须明确 `not_configured`，无浏览器识别、会话或播放。 |
| `limit` | 22 seconds of voiced synthetic input; Chromium mic processing is bypassed in this case only so the stationary tone reaches VAD. Require one canonical 640,000-byte PCM upload, no split/retry. Not a check of the exact wording of the limit notice or direct rejection of an oversized client RPC. / 仅本用例关闭 Chromium 麦克风处理，避免稳定音调被抑制；22 秒合成输入只上传一次 640,000 字节 PCM，无切片或重试；不验证提示文案或直接发超限 RPC。 |
| `cancel-stt`, `cancel-chat` | Wait until the loopback HTTP provider received the request, then click **Stop voice conversation**. Assert the exact turn’s cancellation ACK + `cancelled` STT reply, or `chat.abort` on the Chat receipt’s socket with its exact run, `run_only: true`, no `session_key`, and reply `aborted: true`, `dropped: 0`. Observe no subsequent synthesis/play/rearm within the bounded provider hold window. Require exactly one `CANCELLED` terminal after the abort request, before or after its ACK, and no completion for that Chat run. If the terminal names a session, it must match the Chat receipt. An ACK is not proof the external provider stopped computing. / 等实际 provider 请求进入，再点 **Stop voice conversation**；校验准确的 turn，或同一连接上仅按 Chat 回执 run 中止（请求含 `run_only: true`、不含 `session_key`；回执须有 `aborted: true`、`dropped: 0`），中止请求发出后须有且只有一条 `CANCELLED` 终态（可早于或晚于 ACK），如终态含 session 必须与 Chat 回执一致；无成功终态，且无后续合成、播放或重启采集。ACK 不代表 provider 停算。 |
| `disconnect` | Close the actual paired WebSocket while STT is in flight, observe its close, then wait for a distinct live hello (via Reconnect if exposed). Do not replay or rearm. This is not a full Gateway restart. / STT 处理中关闭真实 WS，确认旧连接关闭、新连接 hello，不重放也不重启采集；非完整 Gateway 重启。 |

The process reuses S2's temporary Gateway config/start and CLI pairing (`u-owner`), S3's browser/TLS pinning and v1 framing pattern, and the existing deterministic Chat response shape without the artifact tool. Both servers bind loopback, never the default port. Children receive a small environment allowlist plus fresh `HOME`, `ALEPH_HOME`, app-data and temp roots, with no inherited provider/API/proxy variables. Chromium uses a fresh profile and the fixture certificate SPKI, not an all-cert bypass; the page is restricted to its same origin and the selected WebSocket path. The config, test token, browser ticket, logs and generated media exist only in a private scratch directory removed on normal/handled exit. There is no OS egress sandbox; use trusted builds, and inspect for private scratch after a forced OS kill. Do not pass real credentials, recordings, or the installed service to this fixture.

沿用 S2 的隔离配置、启动、`u-owner` 配对；基于 S3 的 Chromium、SPKI 验证和 v1 帧方案，并复用已有 Chat stub 的确定性响应形状、不启用 artifact tool。两个服务仅监听回环且避开默认端口，子进程环境使用白名单，换成临时 HOME、ALEPH_HOME、应用数据及临时目录，不继承 provider/API/proxy 变量。浏览器用新 profile 和单一证书 SPKI，不做全局证书绕过；页面仅限本源和选定的 WebSocket 路径。配置、token、ticket、日志及音频只写入私有临时目录，正常或已处理的退出会清除。非 OS 出站沙箱；仅使用可信产物，若强制杀进程需检查私有临时目录。勿传真实凭据、录音或已安装服务。

## Embedded assets and queue cancellation / 内嵌产物与队列取消

Append `--bundled` to serve the Panel from the supplied Core and use `--panel-web` to identify the expected build. The browser checks the SHA-256 of the served index. Use `--case exact-queue` to check real queued and running cancellation through `/ws`. This case opens the wire directly and uses a synthetic provider.

加入 `--bundled` 后，由所给 Core 提供其内嵌 Panel，`--panel-web` 提供用于比对的产物，浏览器校验所收到入口的 SHA-256。`--case exact-queue` 通过 `/ws` 直接验证真实排队与运行中取消，使用合成 provider。

The previous Classic browser runner is preserved as a [verified archive](../../archive/removed-leptos-panel/voice-qa-preimages/MANIFEST.json). / 原 Classic 浏览器夹具已[校验归档](../../archive/removed-leptos-panel/voice-qa-preimages/MANIFEST.json)。

## Measurements / 测量

- **Cold/warm:** `cold` = first turn on a fresh Gateway + Chromium instance; `warm` = subsequent turns on that same Gateway/browser and clip, stopping and restarting Voice after rearm. Neither implies a cold OS disk cache. Per stratum the receipt gives raw timings plus `n` and nearest-rank p50/p95; `n=0` yields `null`. Repeat fresh invocations for more cold samples (one per receipt). A p95 from one or a few samples is descriptive only. / 冷态为新 Gateway＋Chromium 第一次，稳态在同一配对及素材下重试，不代表 OS 冷缓存；按组记录原始样本、数量及最近秩 p50/p95，空组为 `null`。要增加冷样本须多次新建，少量样本的 p95 只作描述。
- **Match like-for-like:** hold host/engine version, locale, clip and generated response hashes, provider config/delays, power/device/load and cold/warm strata constant for short/long. Join raw rows across matching successful receipts and recompute nearest-rank (`ceil(q*n)`), not an average of percentiles. Compare synthetic audio runs with the same inputs. / 短长分别对照，相同系统/引擎/语言/媒体/插件/负载与冷热组；汇总匹配原始样本后重新取分位数，不平均分位数。同一合成音源下的结果才可比较。
- **Measurement limits:** browser pipeline uses a generated tone *as fake device input*, deterministic transcription/Chat, and a generated MP3; actual browser decoding/start/end hooks are not an audible signal. Reported timings are observed v1 request/reply/acceptance timestamps and the browser→driver Web Audio start hook timing (includes hook delivery). First captured sample, acoustic end→STT, final→audible and end→audible, memory copies and peak buffering are **unavailable**. Traffic shows transport topology, not peak memory, copy counts, or latency improvement. / 夹具使用合成音调、确定性转写/会话及生成 MP3；真实 Web Audio hook 不等于真实出声，跨进程采样包含递送延迟。首采样、实际发声结束→识别、终态→出声、发声结束→出声、复制次数和内存峰值均不可用；帧拓扑不等于性能收益。

## Packaged native follow-up / 原生包后续实机

1. On a supported macOS host with an explicitly supplied packaged TSX-capable NSH and same-user Desktop IPC Gateway, use S2's private temporary `HOME`/`ALEPH_HOME`, non-default loopback port and owned Desktop IPC endpoint. Use `ALEPH_SHELL_PANEL=tsx`, `ALEPH_SHELL_PANEL_IPC=<owned-socket>` and `ALEPH_SHELL_HOTKEY=disabled` only for this isolated shell. Do not attach to a running user Gateway. Hash assets, record OS, selected locale, engine and on-device availability. Windows/Linux independently validate installed adapters only when assets are available; do not bypass their packaged TSX mount gate. / macOS 使用已获准同用户 IPC 的隔离 TSX 原生包及 S2 私有目录、临时端口和 socket，不附着用户 Gateway；记录产物及本机识别可用性。Windows/Linux 仅在可用时测已安装 adapter，不绕过 TSX 门禁。
2. Keep STT deliberately unconfigured so the installed recognizer is the only possible STT path; confirm permission and locale assets without downloading anything implicitly. Supply test-only Chat/TTS providers. For a real spoken reply use an authorized TTS engine and test-only credentials confined to the private config; the deterministic MP3 is only a tone and cannot pass a real spoken-reply check. Open Voice and verify the mic stays idle until Start. Speak a nonsensitive test phrase, allow natural finish, then verify **actual** recognition, exact terminal, speaker output and rearm. On another turn Interrupt during audible playback; verify audio stops, and switching away or disconnecting releases devices rather than replaying. To verify offline recognition, collect evidence from the installed adapter. / 故意不配置 STT，核对录音权限、离线语言资源且不隐式下载模型；用专用 Chat/TTS，只有获准的真实语音 TTS 可验证真人可听答复。实测开页不采集、真人短句、已安装离线识别、已知终态及扬声器输出、打断与设备释放。验证离线识别需取得已安装 adapter 的证据。
3. For performance use calibrated native render timestamps or declared, approved loopback to measure **first audio**, synchronized with first captured sample/end of speech, correlated STT/acceptance/terminal, actual calls/bytes and separately instrumented allocation/copy/high-water counters. Record only numeric timings and evidence references privately, never live recordings or spoken text. Missing bundle, bridge, credentials, mic, speaker, permission, locale or timing signal makes that stage **unavailable**, not zero. / 性能测试须用原生 render 信号或声明且获准的 loopback；数字回执及引用留私有目录，不留真实录音或文本。缺资源、权限或信号则标不可用，不填零。

## Offline sanity receipt / 夹具自检回执

```sh
python -B -m unittest discover -s qa/nsh_voice -p 'test_*.py' -v
node --check qa/nsh_voice/web.cjs
node --test qa/nsh_voice/*.test.cjs
```

On Windows (Python 3.14.7, Node.js 26.13.1), four Python fixture tests and ten Node wire/correlation tests passed. The fixture checks exact socket/run/session and turn attribution, early or mismatched terminal rejection, and method/frame/audio bounds. The same-source macOS run passed the paired real-Gateway smoke, six matrix cases, and ten matched Classic/TSX browser pairs. See the [dated acceptance and performance report](../../docs/superpowers/runs/2026-11-26-nsh-voice-conversation.md) for scope and native gaps. / Windows 的四项 Python 夹具测试、十项 Node 消息与关联测试通过，覆盖精确 socket/run/session 与语音轮次归属、拒绝过早或不匹配的终态、方法与音频消息边界。macOS 同源产物通过真实配对 Gateway 冒烟、六个矩阵用例和十对 Classic/TSX 浏览器对照。范围及原生未验收项见[分平台验收与性能记录](../../docs/superpowers/runs/2026-11-26-nsh-voice-conversation.md)。
