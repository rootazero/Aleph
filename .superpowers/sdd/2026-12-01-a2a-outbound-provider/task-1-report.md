# A2A outbound provider — Task 1 report

Implemented Task 1 only, building on the uncommitted partial extraction in the existing `refactor/a2a-outbound-transport` worktree. The previously recorded source baselines (255 A2A tests and 117 SSRF tests) were inherited and were not rerun.

## Result

- `aleph-a2a-wire` owns the shared peer DTOs, Legacy/0.3/1.0 codecs, discovery selection, and resolved endpoint types. Core inbound and outbound imports use these same definitions.
- `aleph-ssrf-connect` owns URL policy, hostname/homoglyph and IP classification, all-address DNS checks, and validated address pinning. Core's public validator and each guarded fetch redirect delegate to this validator, retaining Core's blocked-address audit boundary. DNS overrides are available only under tests or the explicitly enabled `test-support` feature.
- `aleph-a2a-outbound` owns HTTP preparation/execution, definitive streaming rejection handling, SSE decoding/folding and transport-only client pooling. It contains no Core, registry, or RegisteredAgent dependency. Native TLS/system-proxy features match the existing transport. Retries and automatic redirects remain disabled.
- Core retains a small transitional adapter translating RegisteredAgent into explicit transport inputs; registry ownership stays in Core.
- IPC retains the exact single-line `pub const A2A_PROVIDER_PROTOCOL: u16 = 1;`. Shared framing enforces an 8 MiB payload cap. Hello carries generation and nonce, and the provider echoes these with protocol and release revision. Each operation carries explicit peer identity, scoped token/headers, and current transport policy. Debug redacts credentials. Errors retain typed categories and delivery status.

## Worker API

`A2AClient::for_endpoint(base_url, peer_id, endpoint: Option<ResolvedEndpoint>, auth_token: Option<String>, pinned_rpc_url: Option<String>, policy: SsrfPolicy)` constructs an explicit transport. `with_headers(HeaderMap)` adds scoped headers. `ResolvedEndpoint::new(Url, RpcProtocol::{Legacy,V03,V1}, streaming)` selects the wire profile. `prepare_delegation(task_id, &A2AMessage).await?.send().await` returns `DelegationResponse::{Unary(Box<A2ATask>), Streaming(SseStream)}` or `DispatchError { delivery, error }`. Discovery/card/probe and legacy send/stream methods remain available. `ClientPool` exposes insert/get/remove keyed by caller-provided peer identity.

`HostFrame::Request.request` is boxed without changing its JSON shape. The supervisor explicitly approved the one-line `src/a2a/sub_agent.rs` dereference needed for the boxed unary response. The final visible provider frame API was preserved as requested. Remote task status/cancel RPC additions are owned by the parent after integration.

## Evidence

- `cargo test -p aleph-a2a-wire -p aleph-ssrf-connect -p aleph-a2a-outbound -p aleph-protocol`: passed, 648 tests across unit/integration targets; two existing protocol doc examples ignored. Standalone counts: outbound 30, wire 50, SSRF 97. Protocol unit tests: 455.
- Ported fixtures retain definitive streaming rejection without resend, streaming idle timeout, terminal/truncated stream behavior, UTF-8 chunk boundaries, shared codecs and SSRF defenses.
- Added registration-free Legacy/V03/V1 fixture verifies selected paths, methods, successful responses, bearer token and scoped API-key header. Added explicit endpoint DNS-pinning fixture and IPC oversize/handshake/credential-redaction assertions.
- `cargo clippy -p aleph-a2a-wire -p aleph-ssrf-connect -p aleph-a2a-outbound -p aleph-protocol --lib -- -D warnings`: passed.
- `CARGO_TARGET_DIR=/tmp/aleph-a2a-core-check cargo check -p alephcore --lib`: passed in 3m35s. Four existing dead-code warnings concern `src/goal/store.rs` and Gateway paired-shell/busy-queue code; no extraction errors or warnings.
- Manual dependency/source scan: no `alephcore`, `CardRegistry`, `RegisteredAgent`, `crate::a2a`, or `crate::security` references in standalone crate sources. Cargo.lock adds only the three extracted workspace crates and their Core dependency entries.

## Residual risks

No provider lifecycle or process fixture is implemented in this task. Parent owns companion integration, remote task status/cancel RPC, and later production routing. Cross-platform runtime behavior was not exercised on this macOS host. Core's previously passed full baseline suites were intentionally not rerun; standalone extracted fixtures and the Core compile check provide the validation for this slice. Original unused Core SSRF source files remain outside the extraction's allowed file scope; their modules now resolve to the standalone crate.
