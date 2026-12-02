# S6 旧 URL 源码核对 / Legacy URL source inventory

## 候选实际安装 Obscura / Candidate installs Obscura

在 macOS 上用空的隔离 `ALEPH_HOME`，通过原生 TLS、1100 px Chromium 打开候选 Runtimes。operator 安装 Obscura v0.2.7 后收到 `started` 和 `done`，界面无需重载便显示就绪。独立配对的 member 收到 `-32000`，没有收到安装事件。下载归档与其中 `obscura` 分别复核 SHA-256，实际安装文件与归档成员逐字节一致，`--version` 返回 `obscura 0.2.7`。Core 正常退出。早期运行遇到 GitHub 匿名 API 配额，最终运行在配额重置后通过。

On macOS with a clean, isolated `ALEPH_HOME`, the operator installed Obscura v0.2.7 from the candidate Runtimes page in Chromium at 1100 px over native TLS. The page received `started` and `done` and showed Ready without reloading. A separately paired member received `-32000` and no install events. The installed executable matched the SHA-256 of the executable inside the independently verified release archive, and `--version` returned `obscura 0.2.7`. Core exited cleanly. An earlier run exhausted GitHub's anonymous API allowance. The verified run completed after it reset.

| 证据 / Evidence | SHA-256 |
|---|---|
| Core (`5d0a8fd4a` runtime slice) | `cc714261139d6a54b40826addee305bd5e149e4c92aa19a347d7ba89bf6b573b` |
| `obscura-aarch64-macos.tar.gz` (67,612,634 bytes) | `fc7e73f23058f18d6d5be983d83b24ba374d12167677657a307a9476c0f5a7c1` |
| Archive member and installed binary | `d09acc26fb1c5b0ea2ef297f55ea2430f765395d8cfd2eda78fcb50458153195` |
| Browser report | `4094e29c6b9e9875c86406eca34422462e7a4c19da251b44de0dc3e1b7395988` |
| Install verification transcript | `482ea9c2b6ac32ca839565db48b2876c0d0d81831950ac4d2150b55ebb5ebc2b` |
| Gateway log | `9943cd204ac90fbb7405238d73df2330b9db4cb8608a4fa7d13fbdfb42c76c6a` |

## Usage 与 Runtimes 的旧书签 / Legacy Usage and Runtimes bookmarks

开启候选书签后，在 1100 px Chromium、Gateway 原生 TLS 和独立 operator 会话中，无查询参数访问 `/dashboard/usage` 和 `/dashboard/runtimes` 均返回 HTTP 200。Usage 渲染团队选择器，收到 `teams.list` 与并发、队列指标。Runtimes 完成首次 `runtimes.list` 后点击刷新，收到 `runtimes.refresh` 成功响应。候选 Usage 尚缺按团队读取的 token 用量，候选 Runtimes 尚缺旧界面的安装及进度。这次刷新验收未触发运行时安装。

With preview bookmarks enabled, both queryless URLs served their legacy pages directly over native Gateway TLS at 1100 px. Chromium rendered the team selector and received the team list and Gateway metrics. After the initial runtime inventory arrived, clicking Refresh returned a successful rescan. The candidate still needs team token usage and runtime installation with progress. Runtime installation still requires a separate run.

| 证据 / Evidence | SHA-256 |
|---|---|
| Core from the four-leaf bookmark build, source in the [bookmark receipt](2026-11-30-nsh-s6-preview-bookmarks-receipt.md) | `e390caab243c21c67e302893106286c33dcbccb1278943838e22f938755f8d8b` |
| Browser report, browser and Core exit 0 | `78b42c2ffa4c0814ff5c16eac2286d81f6dc4b8c520447708f33e0af61c13752` |
| Usage screenshot | `5c0ccdfd29b47f8933fa8b5cd6b9178c6633d64d88bdef8b55e3892827e8cb9c` |
| Runtimes screenshot | `d2bc971077617c096cd16ed1b6c6df0c79cc76bcb1250022032615e8aa130249` |

## 旧运行时安装与进度 / Legacy runtime install and progress

在原生 TLS、1100 px Chromium 与隔离 operator 会话中，旧 `/dashboard/runtimes` 报告 Git 缺失。点击安装后，Core 从本机探测到已有 Git，接收 `runtimes.install` 并发送 `started`、`done`。后续清单已返回 Ready，屏幕仍显示安装按钮。重新载入后卡片显示 Git 2.50.1、实际可执行路径和就绪图标。

The legacy card retained its initial Missing state after the install progress and two successful Ready inventory replies. Reload rendered the resolved executable and removed the Install button. The Core reused an existing executable during this run. Download/bootstrap, failure details and candidate live rendering require separate checks.

| 证据 / Evidence | SHA-256 |
|---|---|
| Gateway Core | `dd5d78a3f5b5d9442978e4ec534e87720d72ed2aa0ddecd0f19fc8c4b23ee53a` |
| Chromium report | `125822626a14c543c5aac8c1b3a47bf93f6323db7cb6c5c1d0629583358bc98a` |
| Run transcript | `383d95c1e30dba6de0fa285f269bdd3c040a2259ef985700dbabbb06274f1d4d` |

## 候选运行时安装 / Candidate runtime installation

在显式候选入口同时连接 operator 与 member。operator 点击 Install git 后，Core 探测到现有 Git。页面收到 `started` 和 `done`，再读清单并直接显示可执行路径。member 的清单和刷新均返回 -32000，整次连接收到零条进度事件。四组浏览器与 Gateway 均正常退出。远程下载安装仍待验收。

The candidate rendered the transition from Missing to Ready without reloading. All four cases used an existing Git executable and paired two distinct subjects on the same Gateway. The operator received both progress frames while the member saw a permission message. The Panel suite passed 176 tests and the Web host passed 48.

| 证据 / Evidence | SHA-256 |
|---|---|
| Core | `cc714261139d6a54b40826addee305bd5e149e4c92aa19a347d7ba89bf6b573b` |
| Native TLS · 390 px | `0a6caa97fe5e674922adb81660b8995eb325ba542553d92fc372ffaca73a6155` |
| Native TLS · 1100 px | `66a35b7d79425740cca33e46ef8ab3c4b30c5908c0930c007ce8cb065b2a2197` |
| Trusted proxy TLS · 390 px | `e61c78598857902c1732afa89acc32d31c1b63842f596076a473e589d6680ccc` |
| Trusted proxy TLS · 1100 px | `9244f291d78d5e5d9a52d15b60a0b29f23eb1f014105e877d3d1af17fefcbca1` |

另在临时 `ALEPH_HOME` 以普通文件占用 obscura 的安装目录。四组测试都观察到 Core 的 `started`、`failed`，operator 页面显示真实文件系统错误，安装按钮重新可用。member 的连接在此期间收到零条进度。 / Reserving the install directory with a file exercised an actual bootstrap failure before the network fetch. Chromium rendered the filesystem diagnostic and re-enabled Install in each case.

| 失败报告 / Failure report | SHA-256 |
|---|---|
| Native TLS · 390 px | `8cb795b99dc1c2416b552fad2e97a31c859324bcaca9af231b4e745b1c39c498` |
| Native TLS · 1100 px | `822fd385c10ef2b4860c7c846c1667f29c5423798d5cc193bafb79910e5dc9c2` |
| Trusted proxy TLS · 390 px | `7ff72bd613b8dcd27fc8f37d0429fb0063b76c83ffc0e6a16a5d9a1077f3e4a6` |
| Trusted proxy TLS · 1100 px | `e0bb87c1dc1f57d01aba805deee16aac177ac273b8cff02697fb583091890cc1` |

## 有数据的团队用量 / Populated team usage

使用上表 Core、独立 SQLite 和本机测试 provider，在已初始化的库写入一条合成 `provider_usage` 事件。operator 在旧 `/dashboard/usage` 选择 `S5 Agent team`，真实 `teams.usage` 返回一个成员、一次调用，页面 `main` 行逐列显示输入 382、输出 176、缓存读 7、缓存写 2、推理 19。独立配对的 member 收到 `teams.list` 空列表，界面上没有该团队和用量行。浏览器与 Core 均退出 0。

The seeded event exercised the actual SQLite aggregation, legacy Gateway RPC and rendered table on native TLS at 1100 px. The operator selected the team and Chromium matched all seven cells of its agent row. A separately paired member received an empty team list. Report SHA-256 `2a7d717782d520f1fb67e81d599f7ecda4eec649b46ed72bd323eb5ee7fb95ba`.

## 候选团队用量 / Candidate team usage

从 `/v1/panel/` 配对后打开 Usage，四组 Chromium 都读到了上一节相同的团队汇总和 agent 明细。独立 member 的目录为空，页面发出零次 `teams.usage` 请求。Core 复用已有团队可见性检查。退出时四个 Core 进程均返回 0。 / After pairing at the explicit candidate entry, the operator saw the same team totals and agent row as in the legacy fixture. A separately paired member received an empty directory and made zero usage requests. All four Gateway processes exited with status 0.

| 传输与视口 / Transport and viewport | Chromium report SHA-256 |
|---|---|
| Native TLS 390 px | `f90534bd16e5e6ae7259c0657ffd6ba2c579c739eedf6cfdb524c164dee81a05` |
| Native TLS 1100 px | `39a375c41578048c55ebf8a77f0fc58999fafa7ed1ec4de5b2e716649ae4bc55` |
| Proxy TLS 390 px | `00e936decac7acc5aa8a47a9ef98436444a6cd147fd40ec97740e69f824c645e` |
| Proxy TLS 1100 px | `0824967c4fab5e919ce5f6626d63c416a1ca72dbcea57233361f24e850be103d` |

构建基线 / Source base `fc84f480316854873e17bec347ba620e18f2689e`. Git binary diff SHA-256 `ebdc49adac1b319a9c24e6974ac1c2b6485eb236ac7240a001022131443941fc`. Core SHA-256 `5829e86c18ce0d2d21bbbdbdce32d3efedd94d6c846b705125a4165bd4309152`. Web index SHA-256 `3fabf4b2c0ccc61308e834f83df3d43db34a3a1465f68c34b9528bec2b831e11`. 测试通过 / Tests passed, 175 Panel and 48 Web host, log SHA-256 `b7379981a3a98f2dfa1851b65d1d53ffbd58df6e26db69f073e1ff4fa17791a1`.

## 无会话库的运行时进度 / Runtime progress without a session store

运行时安装进度沿用连接的 operator 判据。使用真实事件准入函数，分别给同一测试连接接入和移除会话库，两个分支均发送给 operator 并跳过 member。目标测试通过 1 项，退出 0，日志 SHA-256 `2c3402468b69eeac4e3b9c6d11db3f327e52f3fb8bb173f3d870cf24c30bbc26`。

Runtime installation progress uses the connection's operator role. The event admission regression exercised the same connections with and without a session store. Both paths delivered to the operator and skipped the member. The targeted test passed with exit status 0.

## 旧 Cron 入口 / Legacy Cron entry

启用预览书签的隔离 Gateway 使用 macOS arm64 归档 `b90668965979d2afe0d257b861858004dd3b53209528057ea82149b97afe8d5b` 中的 Core，源码 `a866918b6bc95374ebe410f60c60815c1f67d8c7`。原生 TLS Chromium 直达旧 `/dashboard/cron` 返回 200。1100 px 时，operator 选择预置的禁用任务，看到执行历史并从 `cron.runs` 读到预置记录。界面保存改名后，重访同一 URL，`cron.list` 返回新名称及原有禁用状态。独立 member 的列表由 Core 返回 `-32000`。390 px 时，同一 URL 显示旧 Dashboard 菜单，未观察到 Cron RPC 响应。浏览器与 Core 正常退出。

The isolated Gateway used the Core extracted from the macOS archive above with preview bookmarks enabled. Over native TLS, Chromium opened the legacy `/dashboard/cron` directly with HTTP 200. At 1100 px the operator opened the disabled fixture job and its seeded execution history. A rename through the editor persisted after revisiting the URL, and the job remained disabled. Core denied the separate member's list request with `-32000`. At 390 px the same URL showed the legacy Dashboard menu and the fixture observed no Cron RPC responses. Chromium and Core exited successfully.

| 证据 / Evidence | SHA-256 |
| --- | --- |
| Extracted Core | `6f23ed955d75405e0e7710580403753630f81f792ed3e3cdec8e782e4cd90c2d` |
| Chromium report | `99998da80d4fd110271ba7fdbc65d652dbde42792a274df6200755c1730b4517` |
| Gateway log | `092bdf879a1060f02f6d51662a724f62ac3b26162e5811298150115d0b03e6bf` |
| Gateway fixture | `4c023bd5fa5275c91aa8f1cc2423f8b3088169a09fa8d67f5ed926df3bc229cc` |
| Browser fixture | `dc15603bab109a3087a81398a7fa0451838fa5da54924cd9ffa06c90d4deea2b` |

## 旧 Cron 跨窗口更新 / Legacy Cron cross-window refresh

用上述 macOS 整包 Core 在原生 TLS 和 1100 px 下运行两个独立管理员浏览器和一个单独配对的成员。一个管理员在实际编辑器改名，另一个收到变更事件，重读 `cron.list` 并在当前页面看见新名称，原任务仍停用。成员的 `cron.list` 返回 `-32000`，同时收到一条包含任务 ID 的变更事件。浏览器和 Gateway 均正常退出。

Two independently paired operator browsers and one paired member used the same packaged macOS Core over native TLS at 1100 px. A rename in the real editor caused the other operator's page to reread `cron.list` and show the new name without navigation. The job stayed disabled. The member's list request returned `-32000`, while the member also received a change event containing the job ID. The browser and Gateway shut down cleanly.

| 证据 / Evidence | SHA-256 |
|---|---|
| Launch fixture | `4c023bd5fa5275c91aa8f1cc2423f8b3088169a09fa8d67f5ed926df3bc229cc` |
| Chromium fixture | `1e913b2f7d122df24c48a788bdf3fff9bee5c910ed1c942c53a92d2a4f0dd2e9` |
| Chromium report | `c56b26539bb8807d07b84d1dc73ab8b20026d2b674016d79b227824a289a2f97` |
| Shutdown transcript | `3d777c1e57bb9b03c8a84970c193aa2d832f419846f9dcd71524df983f053aeb` |

### Core 变更事件范围复验 / Core change event scope retest

从 `91f28a51c` 应用下列 Core 补丁并按锁文件构建发布版。在相同 1100 px 原生 TLS 旧 Cron 操作中，第二个管理员收到一条变更帧并显示改名。成员的列表请求仍返回 `-32000`，收到的变更帧为零。Gateway 正常退出。

The locked release build applied the Core patch below to `91f28a51c`. In the same legacy Cron flow at 1100 px over native TLS, the second operator received one change frame and displayed the new name. The member's list request returned `-32000` and no change frame reached that connection. The Gateway shut down cleanly.

新编译的 Core 针对事件分类、连接准入和 v1 路由共通过 65 项，再单跑默认忽略的真实 Chromium WebSocket 测试通过。连接准入覆盖有会话库和无会话库时的管理员与成员规则。全 Gateway 测试的结果为 5133 通过、8 失败、8 忽略，失败项在 Capability 事件、运行启动、旧 Chat 参数、RPC 方法台账、转录与可见性守卫。

A fresh Core test build passed 65 event visibility, admission and v1 routing tests. The separately invoked Chromium WebSocket test passed. Admission coverage includes operator and member access with and without a session store. The full Gateway subset ended with 5133 passed, 8 failed and 8 ignored, with failures in capability events, run startup, legacy Chat parameters, the RPC method census, transcripts and visibility guards.

| 证据 / Evidence | SHA-256 |
| --- | --- |
| Core patch | `a586dc64349391ddd5cfe24cbb208d01e20f4a2798a08a8416d0d9e2e2689b73` |
| Core release executable | `c5ae7567e9e3728357018a9cc6f870fc5fac1f63335e10082f205537191db260` |
| Chromium report | `f6c821bd90ad61687bfc4336bdeb6c8b96d32572ac8d1f6cb0d0ca938f36e7a8` |
| Targeted Core admission tests | `3303e02e692b79b77a45d77a9acac9c95ec8a639cb1a534f70633abf095e6aa1` |
| Final targeted Core suite | `e226ad5144c9e0bbf220cd80066684f5c97e278eec9d43266dbcb91b9ccdb73c` |
| Final Chromium WebSocket test | `0e24b345f82f5d1cd4414d51ff099a1e4b902a49af8e4667700f782345d18cad` |
| Full Gateway test transcript | `5a273691578efea62cd4c30b84e78c76e42df6a389d5c54e6ecef1fb030e84b4` |

全量回归仍有失败。针对旧 `chat.send` 位置参数和 Capability 事件超时单独重跑，两项仍失败。专项 Cron 结果覆盖其事件受众和视图行为。 / The broader regression run still has failures. An isolated rerun reproduced both the legacy positional `chat.send` failure and the capability event timeout. The focused Cron results cover the job event audience and view behavior.

| 证据 / Evidence | SHA-256 |
| --- | --- |
| Isolated rerun of two Gateway failures | `c180645c019679f7af3f5b552d5b1789d993242518b2ad07904ffdd90c2e60c7` |

实际 Chrome 通过 `/ws` 分别以管理员与成员复验旧位置参数。`a866918b6` macOS 整包内的 Core 和上述 Cron 复验的 Core 都对 `chat.send ["positional fixture"]` 返回 `-32602`，两种身份均能用命名参数发送，两个 Core 正常退出。两组脱敏结果字节一致，SHA-256 为 `da2d99ea1d4778868180cc2c553496ce53d762b2b6fdd76c95ba05bc02cb88b0`。 / Chromium tested positional Chat through `/ws` with separate operator and member credentials. Both the packaged Core from `a866918b6` and the Cron test Core returned `-32602` for the positional fixture and accepted named sends from both roles. Both Core processes exited cleanly. The sanitized reports have the identical SHA-256 above.

### 旧 Chat 位置参数修复 / Legacy positional Chat repair

`chat.send` 的无模型回退路径现在用现有的派生字段顺序解析位置参数，位置参数沿用原有路由。命名参数仍经原解析器，配置模型的处理路径继续接受命名参数。新 Core 在真实 Chromium `/ws` 中通过管理员、成员两套配对，同一浏览器用例确认位置和命名发送均被接受，数组内对象和已撤下的 `plan_phase` 各返回 `-32602`。隔离 Core 退出码为 0。

The no-provider `chat.send` fallback now decodes positional arguments using the existing derived field order and retains their established routing. The named-parameter parser and the configured-provider entry retain their existing contract. Fresh Chromium connections over `/ws` verified successful positional and named sends for separately paired operators and members. An object in the positional array and the retired `plan_phase` flag both received `-32602`. The isolated Core exited cleanly.

| 证据 / Evidence | SHA-256 |
| --- | --- |
| Fallback source patch from `eef26379c` | `26d11004fb2247872bfcebefdc21f30d75265d6eb4029b5bd464e54b120500ba` |
| macOS locked release Core | `699850641d07bebd43e5b16c080619b99caded40cab8d6ad51f8875c902ae5fe` |
| Chromium report | `508df28fb6ae615c28fb09b1b772e239fca992d0ff0ffc4deffd98ebe4933b90` |
| Browser and shutdown transcript | `d39cef91f8df60dadf111bfb00ae7c6763fb3404302c5698debdb62ba9a6b0e5` |
| Core Chat visibility and retired parameter tests, 23 passed | `abb2648345ce300785cff6571bda695a2d52aefbe5e841c71d8d69b66b90cca2` |

### Gateway 方法角色台账复验 / Gateway RPC role census reverification

为九个已注册方法登记现有角色规则，依据各处理器的身份、会话或分区检查。Terminal 七个 RPC 仍复用同一个能力源和处理器，在原注册点显式列出方法名，供源码台账核对。锁定构建的专项共 47 项通过。另用从 `a866918b6` macOS 归档提取的真实 provider 执行默认忽略的两项 Terminal 测试，验证并发首次创建共享 provider、撤销仅影响对应所有者，以及旧代调用被拒绝。

Recorded the existing role rules for nine registered RPCs based on their identity, session or partition checks. The seven Terminal RPCs name their methods at the registration site, binding the same capability source and handlers. The locked build passed 47 targeted tests. Both real-provider tests passed with the companion extracted from the `a866918b6` macOS archive. They exercised concurrent initial opens, owner-specific revocation and rejection of calls to the revoked generation.

| 证据 / Evidence | SHA-256 |
|---|---|
| Role census and Terminal registration patch | `4a57637af8230832c2c60f9eb1b693a3713c72dda06a309ffd45f85673588f62` |
| Targeted Core regression | `083e6539681272be54d2cbcc7e2b89d84f4bca93d72068ab051857a77b64279b` |
| Packaged Terminal provider | `9477b20540e7a6592bb2050ce0eb9952174b31b978dab79254983de4ff6f51fe` |
| Live provider tests | `b556472404a33b5ccb85a50d29ae4156cb28d6d8da69049690ea5cf9f5910f87` |
| Full Gateway subset rerun | `268bda6f74bd1316573e79bb93e6a511f36daa4057e67478e114cc051c678187` |

同一构建的全 Gateway 子集为 5135 通过、6 失败、8 忽略。位置参数和角色台账两项基线失败已通过。剩余失败涉及 Capability 事件、后台纠偏、斜杠命令的准入及模型、转录来源、ambient actor 调用点台账。 / The same build's full Gateway subset returned 5,135 passed, 6 failed and 8 ignored. The two previous failures in positional Chat and the role census passed. The remaining failures cover capability events, BTW failure signalling, slash-command admission and model selection, transcript provenance, and the ambient actor caller census.

### 转录来源守卫 / Transcript source guard

从 `c28183652` 重新运行的全 Gateway 子集为 **5136 通过、5 失败、8 忽略**。Terminal 的 ambient actor 台账已通过，五项失败涉及 Capability 事件、后台纠偏通知、斜杠命令准入及模型、转录来源守卫。转录来源守卫要求捕获的 `transcripts` 包围实际 `harness.run`。守卫现按现有的 `CHAT_RUN_ATTEMPT.scope` 嵌套检查这一关系。用相同源码扫描器独立编译，原守卫失败，修订后通过。在隔离的源码副本把 `transcripts` 换成 `None`，修订后的守卫仍会失败。

The full Gateway subset rerun from `c28183652` returned **5,136 passed, 5 failed and 8 ignored**. The Terminal ambient actor census passed. The five failures involved capability events, BTW failure signalling, slash-command admission and model selection, and the transcript source guard. The source guard now checks that the captured `transcripts` encloses the actual `harness.run` across the existing `CHAT_RUN_ATTEMPT.scope`. An isolated build with the same scanner failed before the change and passed after it. Replacing `transcripts` with `None` in an isolated source copy still failed the updated guard.

| 证据 / Evidence | SHA-256 |
| --- | --- |
| Full Gateway subset rerun | `0aadb0cc32ec59b90ff842c22ea0590984651665df7f2a2b104123a199c14d09` |
| Guard patch | `da9505294703c5dae6d1d763491962bc3f3f7f1dbd761dcdad3a3392147142ff` |
| Original isolated guard | `b57306249b3a00db2ed7f13080955b19c4378ccb9985e5162f6c758746d0dd46` |
| Updated isolated guard | `1a395e04abfcdcdb21ac9808bbb82eaf67880f11bcb620398c6adc8ead4d8c45` |
| Missing-source control | `0a4ddefe2b49228727c923c9c06f2b50a9f49ea1a04fa0f2009f4348de0719f3` |

从 `b1d99e74c` 重新编译的 Core 通过四项转录来源测试。用同一二进制复跑 Gateway 子集，结果为 **5137 通过、4 失败、8 忽略**。其余失败为 Capability 事件子进程、BTW 播种失败通知，以及两个斜杠命令守卫。

The fresh Core test binary from `b1d99e74c` passed all four transcript source tests. The same binary returned **5,137 passed, 4 failed and 8 ignored** in the Gateway subset. The remaining failures are the Capability event child process, the BTW seeding-failure notification and two slash-command guards.

| 证据 / Evidence | SHA-256 |
| --- | --- |
| Fresh Core transcript source tests | `abc8e939d87da4a3f2b47a49bd9b243fe00fc5f5c62c760cca5a284ac4bb241e` |
| Gateway subset from the same binary | `c4b5d26b2a7cc1bcc230b98c605ad49d8e3d4ac6a6c89e6841bb60d93ca0a314` |

### 候选 Cron 跨窗口更新 / Candidate Cron cross-window refresh

同一 Core 和下列 Web 构建通过原生 TLS、可信代理 TLS 与 390/1100 px 四组 Chromium 实测。两个独立管理员分别执行改名和观察。观察窗口第一次接到变更后读取并显示新名称，第二次变更到达时保留正在编辑的草稿，退出编辑后仅增一次列表读取并显示第二个名称。配对成员四组均得到 `-32000`，收到的变更帧均为零。Panel 177 项测试、Web host 48 项测试通过。

The same Core and the Web build below passed all four Chromium combinations of native/proxy TLS and 390/1100 px. Two separate operators edited and observed the job. The observing window displayed the first rename after a refresh, kept its draft when the second change arrived and made one additional list read after closing the editor. The paired member received `-32000` and zero change frames in every run. All 177 Panel tests and 48 Web host tests passed.

| 证据 / Evidence | SHA-256 |
| --- | --- |
| Panel patch | `1a64c30119fa6ef4dc17c361a57a791d78c21255a93cd596420d6f6eae14ebd1` |
| Web `index.html` | `2932548a7bc9a0e40486fc8adaccc4020fc7a1d41ebaf9f245c6ba9f222d5aa6` |
| Panel and Web host tests | `bcd3089ade0326d6340e6772a10c847f2a70010cca5a26f0c8189f4019c42d` |
| Native TLS, 390 px | `92721b290427fb0d8ea627cd670da6ae6b3f84be4c928b0289be7627c368977e` |
| Native TLS, 1100 px | `72f64f8b647bdb2021a9cbacf646e537c2c5f03bb1aac5d1e81249f0b6f254fd` |
| Trusted proxy TLS, 390 px | `9f7c54f121d2de685806e445b2553ce3714c9594e9d19c520aa024913ee6617c` |
| Trusted proxy TLS, 1100 px | `335a5c933d2a1fcd2dbe265e4e75a9d678aa38a1825f7e22f2aa30e360773d54` |

## 候选 Cron 双视口 / Candidate Cron at both widths

修正 Chromium 夹具：定时任务详情和编辑从显式视口参数读取宽度，并在业务场景内检测实际 `window.innerWidth`，无参数时沿用 390 px。使用页面片段 `#/dashboard/tasks` 进入候选，在原生 TLS 与可信代理 TLS 各跑 390 和 1100 px。四组均读回禁用任务及已有运行历史，完成新建、改名、保留既有失败告警和清除告警，并通过 Core 与 SQLite 核对。候选表面在显式 `/v1/panel/` 下验收，旧路径改向和独立 Heartbeat 另有门槛。

The Chromium fixture now applies the requested width during the scheduled-job detail and editor flows and measures `window.innerWidth` there. The default remains 390 px. All four native/proxy TLS and 390/1100 px combinations opened the candidate `#/dashboard/tasks` fragment, read the disabled job and run history, created a job, renamed it, preserved its failure alert, and cleared it. Core replies and SQLite agreed. These runs used the explicit candidate path. Legacy URL routing and the separate Heartbeat view have their own gates.

| 证据 / Evidence | SHA-256 |
| --- | --- |
| Core | `01c04c7ad7b944096e1d032be1b3ea0cf582e83d2ff4e51c744ce969e37c830a` |
| Web index | `0c055ca50d08d92a2c153279b5f904bcfc04489be9dff5fdb3886b65f2967a7a` |
| QA patch on `b59a6363a` | `5c4ccc2f1bb3501eb9144ce9135baf0e45e3468856f13b003395a3536fad47c8` |
| Native TLS, 390 px | `db558c8ae9b3c47b0f0ffdba8bf2b5e6c689238877df6040cdc0d457d515685f` |
| Native TLS, 1100 px | `8f9ba6e92a8f8a0fab53fb7a9fb7cc8399ad9794e20c5406f4a444958eb2c505` |
| Trusted proxy TLS, 390 px | `fd08e3bd2a7823a6c121a58ade3155460b49e5cd77f1238c867867b116d9ff48` |
| Trusted proxy TLS, 1100 px | `b0604850b27aeda55e8f9004f258e3cb59cd4c9f59b88ab860e3284a5edad244` |

## 旧 Dashboard Overview / Legacy Dashboard Overview

使用 `a866918b6bc95374ebe410f60c60815c1f67d8c7` 的 macOS 整包内 Core，在原生 TLS 上以两个独立配对的 Chrome 上下文访问 `/dashboard/overview`。开启书签预览时，两个视口仍从旧入口得到 HTTP 200。390 px 重新加载后，页面读取 `memory.stats`、`system.info`、`health`、`activity.stats`，订阅 `**`，并在 Recent Activity 中显示另一个浏览器加入。另一个浏览器关闭前，原页面已发送一次通配订阅取消。关闭后 2.5 秒内未见 `presence.left` 或对应行。随后回到 Dashboard 菜单，Recent Activity 消失，通配订阅取消计数从一增至二。1100 px 对同一子路径未读取 `activity.stats` 或订阅 `**`。

The macOS archive Core from `a866918b6bc95374ebe410f60c60815c1f67d8c7` returned the legacy `/dashboard/overview` at both widths with bookmark preview enabled. After reload at 390 px, the independently paired Chrome page read the four RPCs above, subscribed to `**` and rendered a second browser joining. It sent one wildcard unsubscribe before the second browser closed. Neither the departure event nor its row appeared within 2.5 seconds of closure. Returning to the Dashboard menu removed Recent Activity and increased the unsubscribe count from one to two. The 1100 px leaf made no activity read or wildcard subscription.

`PhoneDashboard` routes this leaf to `Home`. The wide `DashboardRouter` selects `Home` at `/dashboard`. `activity.stats` counts host-wide runs and tasks. The candidate already renders scoped system and Memory metrics. The activity count and feed require a documented audience and lifecycle before enabling a redirect for this leaf. / Owner files are [phone routing](../../../interfaces/webchat/src/platform/phone/dashboard/mod.rs#L59), [wide routing](../../../interfaces/webchat/src/app.rs#L840), [legacy Home](../../../interfaces/webchat/src/platform/wide/views/home.rs#L170) and [Core activity counts](../../../src/gateway/handlers/activity.rs#L22).

| 证据 / Evidence | SHA-256 |
|---|---|
| macOS archive Core | `6f23ed955d75405e0e7710580403753630f81f792ed3e3cdec8e782e4cd90c2d` |
| Two-width Chromium report | `033849397ff082a0dabf68316b59de6b7df6d4e7c4f20f9b97bb858d94dabba7` |

## 旧 Chat 历史直达 / Legacy Chat History bookmark

用从 `a866918b6` macOS 同源归档提取的 Core，在隔离原生 TLS Gateway 启用候选书签后测试旧 `/chat/history`。两个独立 Chromium 浏览器上下文分别以 390 px、1100 px 配对，HTTP 均返回 200，地址中的票据已清除。390 px 的历史页读取 `sessions.list`，显示当前身份的夹具会话，不显示其他身份的会话。点选后返回 `/`，对选中的会话成功读取 `chat.history`，浏览器返回和刷新均重新显示历史列表。1100 px 同一地址显示 Chat 编辑区，并完成会话列表读取。浏览器探针和 Core 均退出 0。

The Core extracted from the `a866918b6` macOS rehearsal archive served the legacy `/chat/history` with preview bookmarks enabled over isolated native TLS. Two Chromium contexts paired separately at 390 px and 1100 px. Both requests returned 200 and removed the pairing ticket from the URL. The phone history used `sessions.list`, displayed the caller's fixture conversation and omitted the other identity's row. Selecting the conversation returned to `/` and read its `chat.history` successfully. Back and reload both displayed the list again. The wide URL displayed the Chat editor and read the session list. The probe and Core both exited 0.

| 证据 / Evidence | SHA-256 |
|---|---|
| Packaged Core | `6f23ed955d75405e0e7710580403753630f81f792ed3e3cdec8e782e4cd90c2d` |
| Chromium report | `e5ab5b9527a5c11ffa8a62ac27bda97140c70a9481bf3238145719aa4861ea07` |
| Run transcript | `3d777c1e57bb9b03c8a84970c193aa2d832f419846f9dcd71524df983f053aeb` |
| Fixture launcher | `d1edf5aef1606bfe3d02c31168b8400f9dbd550e9f821f38a112cd90b90e54d8` |
| Chromium fixture | `617267fa2981b9047ed29e195e88904e2b080b6f0d9d9bb1d0542b1e66caefa6` |

## 路由清单 / Route inventory

核对基线为 `405fc47988aa3fda3f30a86bf134bb909683d47f`。表内路由来自实际的生产 Router、旧界面生成的链接或 Gateway 的 HTTP 挂载。候选行为来自当前代码。 / Source reviewed at the recorded commit. Routes come from the production router, links generated by legacy views, or the Gateway HTTP mount. Candidate behavior is read from the current implementation.

| 生产 URL / Production URL | 旧行为与正式入口验收 / Legacy behavior and acceptance |
| --- | --- |
| `/`, `/chat`, `/chat/history` | `/` 与 `/chat` 进入 Chat。手机 `/chat/history` 切换到会话列表；在同一身份内从列表打开会话，再用返回、刷新验证列表与会话选择。候选已有 Chat 和 Sessions 模块，初始 URL 契约尚未承接这些路径。 / Root and `/chat` open Chat. Phone has a separate history route. Verify history, reload and selection with the same identity. The candidate has both modules and needs initial URL coverage. [Mode](../../../interfaces/webchat/src/components/mode_sidebar.rs#L46) · [Phone Chat](../../../interfaces/webchat/src/platform/phone/chat/mod.rs#L92) · [Candidate route](../../../interfaces/panel/shell/Shell.tsx#L39) |
| `/dashboard`, `/dashboard/overview`, `/dashboard/cron`, `/dashboard/tasks`, `/dashboard/logs`, `/dashboard/runtimes`, `/dashboard/usage`, `/dashboard/subagents`, `/dashboard/trace`, `/dashboard/memory` | 宽屏 `/dashboard` 打开 Overview，手机打开 Dashboard 菜单，`/dashboard/overview` 是手机叶子页。旧宽屏 `/dashboard/memory` 跳到 `/memory?view=table`。候选片段已覆盖主要 Dashboard 页和 Memory 跳转，Trace 需落实旧数据与受众。核对 `/dashboard/tasks` 的定时任务默认页与 Heartbeat 入口。 / Wide Dashboard opens Overview and phone opens the Dashboard menu. Phone has a separate Overview leaf. The wide memory route redirects to the Vault. Check the current candidate aliases, Trace and its audience, and Tasks with its Scheduled Jobs and Heartbeat surfaces. [Wide](../../../interfaces/webchat/src/app.rs#L831) · [Phone](../../../interfaces/webchat/src/platform/phone/dashboard/mod.rs#L56) · [Candidate](../../../interfaces/panel/web/host.js#L23) |
| `/memory`, `/memory?view=table`, `/memory?view=table&note=<encoded>`, 手机 `/memory/graph`、`/memory/list`、`/memory/note` | 保留 Vault 视图和由旧界面复制的 `note` 路径。用同路径异分区夹具验证授权，并验证旧链接省略精确分区时的解析行为。手机独立子页逐一验证。 / Preserve the Vault view and the copied note address. Use same-path notes in distinct partitions to verify authorization and the resolution of a legacy address lacking a partition. Check each phone leaf. [Vault query](../../../interfaces/webchat/src/platform/wide/views/memory/mod.rs#L269) · [Copied link](../../../interfaces/webchat/src/platform/wide/views/memory/mod.rs#L961) · [Phone](../../../interfaces/webchat/src/platform/phone/memory/mod.rs#L159) |
| `/more`, `/more/alerts`, `/more/alerts/` | 旧页为手机菜单和 Alerts。核对菜单返回、系统和 Telecom 通知、未读和清理。候选已在片段 URL 验收执行审批，当前 Alerts 片段精确匹配且省略末尾斜杠。 / Check menu return, system and Telecom notifications, unread state and cleanup. Candidate fragments have execution-approval evidence. The current Alerts matcher expects the fragment without the trailing slash. [Phone router](../../../interfaces/webchat/src/platform/phone/more.rs#L45) · [Candidate](../../../interfaces/panel/web/host.js#L118) |
| `/settings` 及子页 / Settings and leaves | 有对应候选片段的旧子页为 `appearance`、`behavior`、`providers`、`embedding-providers`、`execution`、`sessions`、`skills`、`memory`。`general`、`search`、`reranking-providers`、`generation-providers`、`browser`、`network`、`mcp`、`plugins`、`acp`、`security`、`policies`、`workspaces`、`channels` 和 `channels/<id>` 各需验证效果、授权和所选目标。 / Eight leaf fragments already exist. Check effects, access and selected targets for the other production leaves individually. [Legacy routes](../../../interfaces/webchat/src/app.rs#L909) · [Candidate fragments](../../../interfaces/panel/web/host.js#L36) |
| `/agents`, `/agents/<id>/<tab>`, `/teams`, `/teams/{overview,kanban,plan,replay,workers}`, `/projects`, `/extensions` | Agents 的 ID 和 tab 由旧路由解析。手机 Teams 有独立叶子，旧 Projects 由宽屏 `ProjectsView` 按所选项目渲染，候选 `#/projects` 打开共享项目目录。核对直接打开和刷新后的目标、拒绝越权读取，以及扩展的安装、更新、卸载。 / Preserve the parsed agent and tab and the distinct phone Teams leaves. The wide legacy Projects view renders the selected room and the candidate bookmark opens the room directory. Check the target after direct access and reload, caller visibility, and extension lifecycle. [Agents](../../../interfaces/webchat/src/platform/phone/agents/mod.rs#L167) · [Teams](../../../interfaces/webchat/src/platform/phone/teams/mod.rs#L84) · [Projects and Extensions](../../../interfaces/webchat/src/app.rs#L803) |
| `/?bt=<ticket>`、`/?token=<token>` | Gateway 当前生成 `/?bt=`。旧 Web 读取 `bt` 和 `token`，完成后从地址栏移除凭据并保留其余查询项。候选 Web 用同源 `/v1/session` 和 `/v1/ws`，当前初始路由在 URL 有查询串时返回 `null`。验收已配对、鲜配对、过期与撤销身份，以及凭据清除、Cookie 和来源判据。 / Gateway emits `/?bt=`. The legacy Web client reads both credential query keys and scrubs them while preserving the remaining query. Candidate Web uses the same-origin session and socket endpoints and currently skips initial routing when the URL has a query. Check paired and new sessions, expiry and revocation, URL cleanup, cookies and origins. [Link producer](../../../src/gateway/handlers/gateway_ticket.rs#L124) · [Legacy read and scrub](../../../interfaces/webchat/src/context.rs#L383) · [Candidate](../../../interfaces/panel/web/host.js#L118) |
| `/terminal`、`/viewer/browser`、已发布 DOM 扩展 / Published DOM extensions | 按独立消费者复验。Terminal 使用旧宽屏渲染。Viewer 是专用 Gateway 路由，保持 `#grant_id=…&nonce=…`。DOM 扩展以真实目录、授权挂载及资产退回状态验收。 / Retest each consumer independently. Terminal uses the wide legacy view. Viewer is a dedicated Gateway route with a grant fragment. Verify DOM declarations, authorized mounting and asset withdrawal from the real catalog. [Terminal](../../../interfaces/webchat/src/app.rs#L811) · [Viewer](../../../src/gateway/server/mod.rs#L1242) · [Consumer receipts](2026-11-29-nsh-s5-viewer-dom-receipt.md) |

候选正式 URL 验收仍待运行。两个 TLS 路径各需覆盖宽屏和 390 px，验证实际渲染、资源 MIME、`nsh.wasm`、历史导航、受限 RPC 和身份变化。 / Staging runs for production URLs remain open. Each TLS path needs a wide and a 390 px run with rendered content, asset MIME, `nsh.wasm`, browser history, scoped RPC and identity changes.
