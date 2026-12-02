# NSH Voice 浏览器验收 / NSH Voice browser verification

使用 Chrome 158.0.8127.89、原生 TLS、本地合成音源和隔离 Core。真实 Web v1 会话通过配对后，成功用例完成录音、Core 转写、Chat 终态、语音合成和浏览器播放。权限拒绝、纯配置、转写取消、Chat 取消与断连分别运行，每次 Core 实际退出码为 `0`。录音上限用例提交恰好 640,000 字节的 16 kHz 单声道 PCM，对应 20 秒。探针增加等待预算，产品上限沿用既有契约。

The paired browser used Chrome 158.0.8127.89, native TLS, a local synthetic audio source and an isolated Core. The successful case exercised capture, transcription, the terminal Chat response, synthesis and browser playback. The denial, configuration-only, transcription cancellation, Chat cancellation and disconnect cases ran independently. Each Core exited with status `0`. The duration-limit case submitted exactly 640,000 PCM bytes at 16 kHz mono, equivalent to 20 seconds. The fixture now allows extra time for that case to reach playback.

候选 Core SHA-256 / Candidate Core SHA-256 `232a8396f16d728290a5acf9aae54d9b172ef0fb837b861ce98f635dd4558477`。NSH Web Wasm SHA-256 `60ed2c8015bb586571173962b04330b0367700a6228af0482e4f77f11ee05c5f`。

| 用例 / Case | 报告 SHA-256 / Receipt SHA-256 |
| --- | --- |
| `success` | `1d0e6a2e6d457f1f6e63766df82900a06c0656e1910ccdba67d1392811abc76e` |
| `permission` | `be109df36f257c8ce5419c2424a6de6d7fd0b397c2664c280b262fbee23d58d6` |
| `config-only` | `8e35d811efff0f91ff4acea48e323765da325274a0704a90b386e89a5ae07caf` |
| `cancel-stt` | `ef18f206e135537c1a2a5be9e60bcb99cb283bf7ccaf7b6e793f4507f3c193db` |
| `cancel-chat` | `a86affc2fb67d881f1ce9dc055b8c01835aaea0af50afe08e20949bdc921bff1` |
| `disconnect` | `e9e2fb3985d1073ea0636bdf8f9924e3b571fe9161978f7dd730eb56e3c006eb` |
| `limit` | `c24775afb7b80897e6230822d2e2f1603ff3a8c6b75c3a3b3ef2734f76c6b5a3` |

```sh
python3 qa/nsh_voice/run.py --server "$CANDIDATE_CORE" --panel-web "$CANDIDATE_WEB" \
  --node-modules "$NODE_MODULES" --chrome "$CHROME" --output "$EVIDENCE/limit" \
  --case limit --clip limit
```

其他行逐次使用独立输出目录和相应的 `--case`，采用默认短音源。合成音源和浏览器播放钩子验证数字音频链路。物理麦克风与实装平台音频复验归入最终包验收。

For the other rows, use the matching `--case` and a fresh output directory, with the default short clip. The synthetic source and browser playback hook verify the digital audio path. Physical microphones and installed platform audio remain part of the final package gate.
