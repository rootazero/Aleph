# Shell #26 微信发送回执与撤权 / WeChat send receipts and revocation

2026-12-15 · `codex/shell-local-delivery` · 基线 / Base `97ed3b030ea4` · [上轮记录 / Previous run](2026-12-14-shell-trusted-operator.md) · [批准设计 / Approved design](../specs/2026-12-13-shell-local-operator-design.md)

## 交付边界 / Delivery boundary

Core 绑定发送通过 `LiveDelivery` 逐次复验适配器 future，IRC、XMPP、Nostr 和 Webhook 的后台队列在实际写入处复验。受限发送不会进入持久重试队列。基线微信适配器在一次发送中按分片重试。服务收到完整 POST 后，如果回执无法解析，适配器可能重发相同分片并继续下一片。

Core polls the adapter future under `LiveDelivery` for bound sends. The IRC, XMPP, Nostr and Webhook background queues validate the source at the writer. Restricted sends skip the durable retry queue. The baseline WeChat adapter retried individual chunks within one send. A complete POST could reach the server, then an unreadable response could trigger another POST for the same chunk and progression to the next chunk.

微信适配器现在把受限发送的 HTTP 错误映射为 `DeliveryIndeterminate`，停止重试和发出后续分片。HTTP 错误包含传输、状态和解码失败，即使本次错误发生在提交之前，也按可能已提交处理。普通发送继续使用配置的重试次数。收到已解码的服务拒绝或会话过期回执时，继续使用原有处理。

For a guarded WeChat send, an HTTP error now returns `DeliveryIndeterminate` and stops retries and subsequent chunks. This covers transport, status and decoding failures and conservatively treats errors that precede submission as potentially committed. Ordinary sends keep the configured retry count. Decoded provider refusals and session expirations use the existing handling.

## 307 重定向复验 / HTTP 307 follow-up

在应用层修复后，带有成功响应正文的 HTTP 307 仍使客户端写入 `first, first, second`。受控请求现在使用独立的惰性客户端，禁用重定向及内部重试，并要求 2xx。实测只收到一次 `first`，返回结果不确定。独立构建 67 项通过。下方四例数据属于前一阶段。当前版本在原基线上还会触发重定向失败。

After the application retry fix, a 307 with a success body still produced three POSTs. The guarded client disables redirects and transport retries and requires 2xx. The listener now receives only the first POST and the outcome is indeterminate. All 67 standalone tests passed. The four-case results below predate this change. Replaying the original baseline now also fails the redirect case.

## 本机证据 / Loopback evidence

测试使用 `127.0.0.1` 上的真实 HTTP 监听器。服务完整解码每个 `sendmessage` 请求后记录正文，首个请求按用例收到损坏或有效的回执。撤权用例在服务收到首个正文后、返回有效回执前撤销测试来源。

The tests use a real HTTP listener on `127.0.0.1`. The server decodes and records each complete `sendmessage` body, then returns a malformed or successful receipt for the first request. The revocation test invalidates its test source after the server receives the first body and before it sends a successful receipt.

| 用例 / Scenario | POST 正文 / POST bodies | 结果 / Result |
| --- | --- | --- |
| 基线受限，损坏回执 / Baseline guarded, malformed receipt | `first → first → second` | 证实重复写入，断言失败 / Duplicate write reproduced, assertion failed |
| 修复后受限，损坏回执 / Fixed guarded, malformed receipt | `first` | `DeliveryIndeterminate` |
| 普通，损坏回执 / Ordinary, malformed receipt | `first → first → second` | 成功 / Success |
| 受限，有效回执 / Guarded, successful receipt | `first → second` | 成功 / Success |
| 首个请求后撤权 / Guard revoked after first request | `first` | 来源终止适配器 future / Source terminates adapter future |

基线执行 4 项，预期故障 1 项，对照通过 3 项。修复后独立构建通过 66 项，其中 4 项为 HTTP 回环。4 个回环用例另重复执行 20 轮，共通过 80 项。环境为 macOS、Rust 1.99.1、Tokio 1.53.3、reqwest 0.13.5。

The baseline ran four cases with one expected failure and three passing controls. The fixed standalone build passed 66 tests, including four HTTP loopback cases. Repeating the four loopback cases for 20 runs yielded 80 passes. The environment was macOS with Rust 1.99.1, Tokio 1.53.3 and reqwest 0.13.5.

独立构建覆盖真实微信适配器、REST 客户端、分片代码与从生产文件提取的 `LiveDelivery`。本轮未运行全量 Core 或正式签署宿主，未验证远端提供方的提交状态、HTTP 客户端内部重定向或其他适配器的外部送达。测试仅使用模拟实时来源和本机 TCP，无凭据、外部消息或启用操作。已提交给服务的首个 POST 无法由撤权测试撤回。

The standalone build exercises the real WeChat adapter, REST client, chunking and `LiveDelivery` extracted from its production source. The full Core suite, signed host, remote provider commit, internal HTTP redirects and external delivery on other adapters were outside this run. The tests use a simulated live source and local TCP, with no credentials, external messages or activation. The revocation test cannot withdraw a first POST already received by the server.

## 复现 / Reproduction

从此工作树根目录运行。依赖需在 Cargo 缓存中。基线适配器由 Git 对象写入 `target/`，并挂接同一测试文件。

Run from this worktree root with the dependencies in the Cargo cache. The baseline adapter comes from a Git object under `target/` and runs the same test file.

```sh
mkdir -p target/wechat-delivery-check
cp Cargo.lock target/wechat-delivery-check/Cargo.lock
cat > target/wechat-delivery-check/prepare.py <<'PY'
import json
import subprocess
import sys
from pathlib import Path

root = Path.cwd()
work = root / 'target/wechat-delivery-check'
(work / 'src').mkdir(parents=True, exist_ok=True)
(work / 'Cargo.toml').write_text('''[package]
name = "wechat-delivery-check"
version = "0.0.0"
edition = "2021"

[workspace]

[dependencies]
aleph-slot-api = { path = "../../crates/aleph-slot-api" }
async-trait = "=0.1.92"
axum = "=0.8.9"
chrono = "=0.4.45"
proptest = "=1.12.0"
regex = "=1.13.1"
reqwest = { version = "=0.13.5", default-features = false, features = ["blocking", "json", "multipart", "native-tls", "stream", "query", "form", "charset", "http2", "system-proxy"] }
serde = { version = "=1.0.229", features = ["derive"] }
serde_json = "=1.0.154"
tempfile = "=3.27.0"
thiserror = "=2.0.21"
tokio = { version = "=1.53.3", features = ["macros", "rt-multi-thread", "sync", "time", "net", "fs"] }
tracing = "=0.1.44"
''')

def path(relative):
    return json.dumps(str(root / relative))

bus = (root / 'src/event/global_bus.rs').read_text()
guard = bus[bus.index('/// A synchronous restriction.'):bus.index('/// Global event wrapper')]
(work / 'src/live_delivery.rs').write_text('use std::sync::Arc;\nuse serde::{Deserialize, Serialize};\n' + guard)
adapter = Path('src/gateway/interfaces/wechat')
module = adapter / 'mod.rs'
if '--baseline' in sys.argv:
    baseline = work / 'baseline'
    baseline.mkdir(exist_ok=True)
    for source in (root / adapter).iterdir():
        if source.name != 'mod.rs':
            link = baseline / source.name
            if not link.is_symlink():
                link.symlink_to(source)
    original = subprocess.check_output(
        ['git', 'show', f'97ed3b030e:{module}'], text=True,
    )
    module = baseline / 'mod.rs'
    module.write_text(original + '\n#[cfg(test)]\nmod delivery_tests;\n')
(work / 'src/lib.rs').write_text(f'''#![allow(dead_code, unused_imports)]
#[path = {path('src/sync_primitives.rs')}]
mod sync_primitives;
mod event {{
    #[path = {path('target/wechat-delivery-check/src/live_delivery.rs')}]
    pub mod global_bus;
}}
mod gateway {{
    pub mod channel {{ pub use aleph_slot_api::channel::*; }}
    #[path = {path('src/gateway/channel_chunking.rs')}]
    pub mod channel_chunking;
    pub mod interfaces {{
        #[path = {path('src/gateway/interfaces/plugin.rs')}]
        pub mod plugin;
        #[path = {path(module)}]
        pub mod wechat;
    }}
}}
mod utils {{
    #[path = {path('src/utils/text_format.rs')}]
    pub mod text_format;
    pub mod paths {{
        pub fn get_config_dir() -> std::io::Result<std::path::PathBuf> {{
            Ok(std::path::PathBuf::from("."))
        }}
    }}
}}
''')
PY

python3 target/wechat-delivery-check/prepare.py --baseline
NO_PROXY=127.0.0.1 CARGO_BUILD_JOBS=2 \
  CARGO_TARGET_DIR="$PWD/target/wechat-delivery-check/build" \
  cargo test --offline --manifest-path target/wechat-delivery-check/Cargo.toml wechat::delivery_tests
# Expected exit 101. The malformed and redirect cases each see three POSTs.

python3 target/wechat-delivery-check/prepare.py
NO_PROXY=127.0.0.1 CARGO_BUILD_JOBS=2 \
  CARGO_TARGET_DIR="$PWD/target/wechat-delivery-check/build" \
  cargo test --offline --manifest-path target/wechat-delivery-check/Cargo.toml
# Expected exit 0 with 67 passing tests after the redirect follow-up.
```
