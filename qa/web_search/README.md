# qa/web_search — the web search face on a real wire

NSH 设置页的配置写入、连接验证和 Desktop IPC 验收另有记录。下面的 fixture 覆盖工具运行时的供应商参数、注册表顺序与回退。 / The NSH settings receipt covers configuration writes, connection verification, and Desktop IPC. The fixture below exercises tool-runtime provider parameters, registry order, and fallback. [NSH 搜索设置验收 / NSH Search settings verification](../../docs/superpowers/runs/2026-12-06-nsh-search-settings-verification.md)

Six phases, each one claim:

| phase | claim | why an in-process test cannot make it |
|---|---|---|
| `reach` | a parameter the model named (`recency: "week"`) arrives in the backend's query string as `time_range=week` | the unit test asserts what `SearchOptions::searxng_time_range` returns. That value and an HTTP request are two objects on two paths, and this repo has shipped a feature whose only defect was the second one — fifteen per-provider decoders translating a freshness value no caller could set. |
| `order` | when a request needs a dimension only one backend can carry, that backend is asked first | `ordered_candidates` is unit-tested with mock providers. Whether the sorted list is the one a booted server's registry actually walks is a different question, and it is settled by which backend received a request. |
| `degrade` | a dimension nobody configured can express is reported to the model, not dropped | the note is generated in the registry; whether it survives the tool face, the result mapping and the tool-output pipeline into the model's next request is a claim about four layers. |
| `empty` | a backend answering "zero results" does not end the chain | the shape that shipped for four rounds: a default provider returning `[]` stopped eight others and the SERP fallback from ever being asked. |
| `demote` | a backend that failed on the previous search is not asked again on the next one, while a live backend answers | `ordered_candidates` is unit-tested against mock providers whose ask counters the test can read. On a real wire the answer is byte-identical either way — the chain has always failed over — so the only observable difference is how many HTTP requests the dead backend received, which needs a real backend that records them. |
| `fanout` | naming two backends asks both, concurrently, and merges their answers into one set | the merge is unit-tested over hand-built vectors. Whether two *configured* backends are both dispatched, and whether the same page found by both collapses to one row on the way to the model, is a claim about the registry, the url normaliser, the tool face and the tool-output pipeline together. Its `fallback_providers` is deliberately empty, so a chain run could never reach the second backend — that is what makes it a claim about fan-out rather than about failover. |

Every phase anchors before it negates. `"answered after" not in output` and
`no request arrived` are both satisfied by a turn that never ran, so each phase
first proves the search returned something.

## The one backend this can point at

SearXNG. Seven of the nine providers hardcode their endpoint, and the ninth
(firecrawl) needs a credential nobody has here. So these phases prove the
**wiring** — options reach a provider's request builder, the registry orders
and fails over, the notes reach the model — and say nothing about the other
eight backends' own request builders.

That gap is covered at the source level instead, by
`search::providers::capability_census`: it reads each provider's source and
asserts that a declared capability bit corresponds to a request builder that
actually calls the matching mapper. The two are complementary and neither
replaces the other — the census cannot see a wire, and this fixture cannot see
eight of the nine backends.

`fanout` runs two mock SearXNG instances configured under names that are *not*
the provider type (`alpha` / `bravo`), and hands each of them one url the other
also returns — spelled differently (`?utm_source=…` on one side, `www.` and a
trailing slash on the other). Both of those choices are load-bearing:

* the differing spellings mean a merge that collapses them went through url
  normalisation, and one that keeps both did not — string equality passes
  neither way, so the count is the only place the difference shows;
* the names being different from the provider type is what caught the round's
  last defect on this fixture's **first run**. Each provider stamps
  `SearchResult::provider` with its own `NAME` — the provider *type* — while
  `provider_used` and the tool face's `providers` parameter use the
  *configuration key*. On the ordinary config where key equals type the two
  coincide, so the only place the two vocabularies can be told apart is a
  fan-out over two instances of one provider type. Every row said `searxng`
  while the summary said `alpha+bravo`, which made per-row attribution useless
  in precisely the situation it was added for.

`demote` is the phase whose green is easiest to fake. Both of its backends are
mock SearXNG instances configured under different names (`dead` / `live`), so
they declare **identical** capabilities, and its searches ask for no dimension
at all — leaving recent health as the only thing in `ordered_candidates` that
can separate them. A phase where capability could also explain the order would
be reporting a green about the wrong mechanism. And the assertion is a request
count, not the answer: an answer produced by asking the dead backend again and
failing over reads exactly like one produced by not asking it.

`order` is the one phase that reaches the network: Exa's endpoint is fixed at
`api.exa.ai` and its key here is deliberately invalid. The phase does not
depend on what happens out there — an auth failure and an unreachable host are
the same event to it — only on the fact that Exa was asked *before* SearXNG,
which the answer's notes report.

## Mutation — what proves these phases are not vacuous

A real-machine assertion "reached the code it claims to test" is a proposition
to be proved, not assumed. Break the fix and the phase must go red:

* **run 2026-08-31** — `SearchOptions::searxng_time_range` forced to `None`:
  `reach` failed on exactly the `time_range=week` assertion, on a binary built
  24 s earlier, and the other three assertions stayed green. The anchor
  ("a search result reached the model") passing is the half that matters: it
  says the phase reached the classifier rather than dying before it.
* **run 2026-08-31** — the zero-result branch in `SearchRegistry::search`
  reverted to returning on an empty vector: `empty` failed, and the backend
  logs said why — the zero-result mock received four requests and the second
  backend received none.
* **run 2026-09-01** — `merge_by_rank`'s dedup disabled (`seen.insert(...)`
  evaluated for its side effect, the branch forced true): `fanout` failed on
  exactly its two merge assertions — 4 rows where 3 are expected, and the
  "merged" note absent — while the anchor, both dispatch assertions, the
  attribution assertion and the whole control arm stayed green.
* **not run** — `ordered_candidates` returning its input unsorted should fail
  the `order` phase's domains arm while its control arm stays green. Written
  down rather than performed, so it is a claim about this fixture that nobody
  has tested yet.
* **not run** — dropping the `note_failure` call from the chain's error arm
  should fail `demote` on exactly two assertions (the dead backend's request
  count, and the second arm's "reports no failure") while both anchors stay
  green. The equivalent mutation *has* been performed at the source level
  against `a_backend_that_failed_is_not_reached_again_while_one_ahead_answers`;
  that it also reddens this fixture is so far only a claim.

### An instrument that lied on this fixture's first run

The per-row attribution assertion was first written as `'"provider"' in text`.
A tool_result's content is the JSON document *encoded as a JSON string*, so the
field is present in the payload as `provider\":\"alpha` and the substring test
reported a missing field that was right there — a FAIL sitting next to a
genuine one, in the same run, indistinguishable by eye. The structural
assertions now parse (`payload()`); the phases that assert on prose still use
substrings, where the encoding does not matter.

## 合并对照 / Merge comparison

Run `bash qa/web_search/bench_merge.sh BASE_REVISION` with the Rust dependencies cached locally. The release probes compare the selected Git revision with the working tree. After timing, the script checks canonical keys, complete ordered results, source indices and duplicate counts across 8,320 deterministic inputs. The intentional change for non-default ports has its own unit test.

本机已缓存 Rust 依赖时，用 `bash qa/web_search/bench_merge.sh BASE_REVISION` 对比指定 Git 版本与工作区的 release 实现。计时后脚本会对照 8,320 组确定性输入的规范化键、完整结果顺序、来源索引和重复数。非默认端口的预期行为变化由单元测试单独覆盖。

## Running

macOS 和 Linux 默认开放 Desktop IPC。Windows 交付构建在命名管道完成异账户验收前会拒绝启动 IPC。Windows 上的 `desktop` 场景仅用于隔离的原生诊断构建，默认构建可直接运行 `gateway`。详见[发行限制](../../docs/reference/DESKTOP_SHELL.md)和[本次回执](../../docs/superpowers/runs/2026-12-12-search-provider-capability-verification.md)。 / Desktop IPC is available by default on macOS and Linux. Windows builds refuse IPC pending cross-account Named Pipe verification. Use an isolated diagnostic build for Windows `desktop` scenarios. Default Windows builds support `gateway`. See the [release constraints](../../docs/reference/DESKTOP_SHELL.md) and [verification receipt](../../docs/superpowers/runs/2026-12-12-search-provider-capability-verification.md).

```
./qa/web_search/run.sh reach
./qa/web_search/run.sh order
./qa/web_search/run.sh degrade
./qa/web_search/run.sh empty
./qa/web_search/run.sh fanout
./qa/web_search/run.sh demote
./qa/web_search/run.sh catalogue

KEEP=1 ./qa/web_search/run.sh reach    # keep the scratch dir
SKIP_BUILD=1 ./qa/web_search/run.sh …  # reuse the binary already built
```

第二个参数可选 `desktop` 或 `gateway`。省略时保留 Gateway 模式。以下命令分别运行本机 IPC 和 Gateway WebSocket 回放。 / The optional second argument selects `desktop` or `gateway`. Omitting it preserves Gateway mode. Run both transports with the loop below.

```bash
for transport in desktop gateway; do
  for phase in catalogue reach order degrade empty fanout demote; do
    bash qa/web_search/run.sh "$phase" "$transport" || exit 1
  done
done
```

本机夹具使用 `aleph-desktop-host` 的真实启动器和绑定 PID 的客户端，以临时配置启动并复用 Core。它检查 Gateway 网络已关闭，全程经桌面 IPC 调用，结束时由宿主请求退出。无需打开图形窗口。使用 `SKIP_BUILD=1` 时需预先构建 `aleph-server` 和 `search_ipc` 示例。 / The native fixture uses the production launcher and PID-bound client in `aleph-desktop-host`. It starts and reuses a Core with a temporary profile, checks that Gateway ingress is off, calls Desktop IPC, and requests shutdown through the owner. It opens no GUI. With `SKIP_BUILD=1`, build both `aleph-server` and the `search_ipc` example first.

`catalogue` 检查精确分组、两个禁用的 Webhook 实例、聚合频道服务的 `descriptor.namespace` 值 `aleph/gateway`，以及搜索供应商和禁用频道的热增删。本机还核对逐频道状态和发送参数拒绝，无真实收件人。`reach` 在本机另测草稿与已保存配置的验证标记。 / `catalogue` checks exact namespaces, two disabled Webhook instances, the aggregate Channel service’s `descriptor.namespace` value of `aleph/gateway`, and live addition and removal of a Search provider and a disabled channel. Native checks also cover per-channel status and invalid send parameters without a recipient. Native `reach` verifies the distinct draft and saved probe flags.

Ports default to 18821 (gateway), 18822 (mock provider), 18823/18824 (mock
SearXNG); override with `GATEWAY_PORT` / `MOCK_PORT` / `SEARX_A_PORT` /
`SEARX_B_PORT`.

The SearXNG fixtures bind to the local RFC 1918 IPv4 address selected from
routing. Set `QA_SEARX_HOST` to an address on the test machine to select a
different interface. The Gateway and mock model continue to use loopback.
Search request validation rejects loopback upstreams even when private
networks are enabled.

SearXNG 夹具绑定路由选定的本机 RFC 1918 IPv4 地址。可设置 `QA_SEARX_HOST`
选择测试机上的其他接口。Gateway 和模拟模型仍使用回环地址。即使搜索配置允许
私网，实际搜索请求也会拒绝使用回环上游。
