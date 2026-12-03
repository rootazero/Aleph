# NSH 提供方与工具策略迁移 / Provider and tool policy migration

使用 Core `93816c2cc96efd950b5559586cde373b182cd1931afbebd62e1bff404da73b77`，在原生 TLS 和可信反代上分别以 390 和 1100 px 运行真实 Chromium。20 个用例及其 Core 子进程均退出 0，未请求 Leptos 资产。 / The exact Core and the five Web packages ran in Chromium at 390 and 1100 px on both TLS transports. Every browser case and Core child exited 0, with zero Leptos asset requests.

- ACP 实际创建、探测、修改和删除 harness，独立 member 无权读取配置。 / ACP created, tested, edited and removed a harness, and denied a separate member access to its configuration.
- Search 和 Fetch 实际保存并复读超时及 Crawl4AI 配置。 / Search and Fetch saved and reread the timeout and Crawl4AI configuration.
- Reranking 通过本地夹具发出真实 rerank 请求，并复读配置及验证结果。 / Reranking reached a local fixture and reread the saved configuration and verification result.
- Generation 通过本地夹具验证提供方，核对密钥回显和删除后的读回。 / Generation verified a provider through a local fixture, checked masked credentials and read back removal.
- 工具策略核对取消 Full、保存 Chat 和 Ask，以及 member 只读呈现。 / Tool policies exercised cancelling Full, saving Chat and Ask, and the member read-only view.

| 场景 / Scenario | 运行 / Run | 报告 SHA-256 / Report SHA-256 |
| --- | --- | --- |
| acp-settings | native-390 | `da1d9da475d40deaf2f6ee3f98f1b42ce3ab79f181b726161d13fa12c3bf11b4` |
| acp-settings | native-1100 | `bace97c1ea929be7fceb8bfede9e42c7577a10d16760324b3c632b1a792052c6` |
| acp-settings | proxy-390 | `0ea0b4956666ccba2e274b9271aba42a4b96a9a84ec90c9cdadc42e5cdd15911` |
| acp-settings | proxy-1100 | `9da11a676cf7970199d1f6fc669a44b203c69a2c44701c7435d01815c5e74801` |
| search-settings | native-390 | `ecb1f1c0d0a51aacce521d229995fc548628c07bdd7d82767358c72ef037f493` |
| search-settings | native-1100 | `dcd510c2743511b3d2fe64672da6e1959536582004204d13cd4b3bc6678cf961` |
| search-settings | proxy-390 | `ebd85758b7ef3958d0b290e930ce811033a3713439ab1507bd930b12bdf46f94` |
| search-settings | proxy-1100 | `92c4108b5dec2384fff0894abd46bc38ccd17a8ea90af636a1b193cb95042f35` |
| reranking-settings | native-390 | `fca9b0f7ff54e634d3ff5c824d37df3021cf6ba20ec8f35a47266ea00db33a51` |
| reranking-settings | native-1100 | `70202428318890afe8d328b61e795edf7e7459727809b5f021be4fe15c42f91a` |
| reranking-settings | proxy-390 | `53d03587b06f02d9f4864dfb9c1ad288e97170b22e2d632e1cc2aba30769e313` |
| reranking-settings | proxy-1100 | `ce39322e49e35244ec5dfad45a6d4faf97eba6750dba56ad7df3d29a790ba554` |
| generation-settings | native-390 | `f223c8bd51c3cc86118fad08158d370ed7f12d2d00be416db5477a94560d148f` |
| generation-settings | native-1100 | `6dab160e60005d6da5bb342bcd45d501f5f85c6a23904a7e68904b27dcd28df6` |
| generation-settings | proxy-390 | `da501d7376de48bbafa6c94279afb947b7c784411c1d7586a89cf9bf321421ea` |
| generation-settings | proxy-1100 | `e2d871a9d845236fcb464ad24bcde26dbafdde756e1f3203933e7c0c75358cf1` |
| policies | native-390 | `c6bc3fcdc933d64aa0f7769c6d14e303bb9e22edc6202e4adb43d17980729ac0` |
| policies | native-1100 | `9f73dd489d8f5dd319658dd854dbba21ba2dcf4e371d574d7197d69e5dfa9676` |
| policies | proxy-390 | `1a667c4f7352031561eb198dda071da881613c6e8ce3ef180b7a0a2d453da319` |
| policies | proxy-1100 | `92a5cc3d89754222bea734a4115a309dd2500b0faffe2b6da441de5a457b330e` |

命令 / Command

```sh
python3 qa/nsh_s2_shell/tls_query_handoff.py "$core" "$web" "$out" native 390 --external-assets --acp-settings
```

同一入口接受 `--search-settings`、`--reranking-settings`、`--generation-settings` 和 `--policies`。 / The same runner accepts the other four scenario flags.
