# S6 候选 Heartbeat 读取验收 / Candidate Heartbeat reads

本切片在 NSH 候选的 `#/dashboard/heartbeat` 展示任务列表、任务状态及最近运行记录。三个读取调用 `heartbeat.list`、`heartbeat.get`、`heartbeat.runs` 复用现有 Core 方法与权限判定。保留旧 Tasks/Heartbeat 页供管理操作使用。 / The NSH candidate lists tasks, their status and recent runs at `#/dashboard/heartbeat`. Its three read calls use the existing Core methods and authorization. The legacy Tasks/Heartbeat page remains available for management.

## 实测 / Observations

- 在隔离 Core 配置启用 Heartbeat 和测试供应商。旧 `/ws` 经 operator 配对实际创建了启用的任务，Core 定时器运行探测并持久化 `Error`。测试用的探测名指向不存在的工具。 / An isolated Core with a fixture provider and Heartbeat enabled accepted a real operator create request over `/ws`. The timer executed a probe for an absent tool and persisted its `Error` result.
- Chromium 的独立 operator 和 member 分别经 `/v1/session` 配对，在候选界面打开同一个任务，读取其详情和持久化记录。每个角色、场景均记录 3 条 `/v1/ws` 读取响应，跑通 390 px 与 1100 px 的 Gateway 原生 TLS 和受信反代终止 TLS。4 次 Core 进程均正常退出。 / Separate Chromium operator and member sessions paired through `/v1/session`, opened the same task in the candidate and rendered its details and persisted run. Each role in each case recorded three `/v1/ws` read replies. Both 390 px and 1100 px passed over native Gateway TLS and trusted proxy TLS termination. All four Core processes exited cleanly.
- `just panel-tsx-test` 通过 180 个 Panel 测试与 48 个 Web host 测试。候选测试也覆盖刷新后已删除任务的详情和历史清除。`just panel-tsx-web` 和 release Core 构建通过。 / The Panel suite passed 180 tests and the Web host suite passed 48. The candidate test covers clearing detail and history when refresh finds that the selected task was deleted. The Web bundle and release Core built successfully.

## 构建与证据 / Build and evidence

本地基线 / Local base `d80a8453cbf3db5d2a2ec1551036906a353e7ca1`. Release Core SHA-256 `a03fe134fc170dd43bc03d0343b0af74fae160f84982b173edba30625b2556d5`. Web `index.html` SHA-256 `c14bca7cf0aee38b8cb9947cb74865b444dc1652e9b682ca4db25219c17ae6b2`.

| TLS | 宽度 / Width | Report SHA-256 |
| --- | ---: | --- |
| 原生 / Native | 390 | `eff49549aca35ff00c95a44b898df6ce991bff623c98ca73017b3d0401eddad6` |
| 原生 / Native | 1100 | `eb4f4e873bbe37f68b49c9ce08da2a91508b0c80a42956af0ff4465f54875484` |
| 受信反代 / Trusted proxy | 390 | `45ce1b70bde926812f024508f7145702309b4d2835091ede8b67276983df61b8` |
| 受信反代 / Trusted proxy | 1100 | `77891c5c9fea198645b67c67ecd2150e80cc3f09ebc2c3d6fcf2d84296c3d1b5` |

`heartbeat-candidate-dir` 指向隔离 QA 输出，完成运行的报告为 `verified-*/report.json`。 / The local workspace pointer `heartbeat-candidate-dir` identifies the isolated QA outputs. Completed runs are `verified-*/report.json`.

## 管理操作 / Management operations

候选页沿用五个 operator 方法 `heartbeat.create`、`update`、`toggle`、`wake` 和 `delete`。编辑既有任务时保留未改动的探测设置；连接失效显示结果未知。 / The candidate uses the five existing operator methods. Edits preserve probe settings that the editor leaves unchanged, and connection loss reports an unknown outcome.

四个真实 Chromium 场景分别用独立 operator 和 member 配对。operator 创建任务、改为十分钟与 `Contains` 触发、停用及重新启用，手动运行后在持久历史读回 `Wake`，删除后刷新确认任务已消失。member 可读取任务详情与运行历史，创建和删除均收到 Core `-32000`。四例和隔离 Core 均退出 `0`。 / Four Chromium runs paired independent operator and member identities. The operator created a task, changed it to a ten-minute interval and a `Contains` trigger, disabled and re-enabled it, and read the persisted `Wake` run. After deletion, reload confirmed the task was absent. The member could read task details and history, and Core returned `-32000` for both create and delete. All four runs and the isolated Core exited `0`.

`just panel-tsx-test` 通过 180 个 Panel 测试和 48 个 Web host 测试。Release Core SHA-256 `956879df970b79723dc55e4dc3c5903845f3e93ee4d5ee988a97079166ca4c2a`，候选 Web `index.html` SHA-256 `83254c41ab4b56eb4ae38bbe61968e186760ec7c7331d16ca61223142bbc5c09`。 / The Panel and Web host suites passed 180 and 48 tests respectively. Both the release Core and candidate Web bundle built successfully.

| TLS | 宽度 / Width | Report SHA-256 |
| --- | ---: | --- |
| 原生 / Native | 390 | `c15787585efca077b787b952923097f4c12a18d314252878bd3bd0a82d6199c8` |
| 原生 / Native | 1100 | `1d6722f2c4ebedbd69ba6d7f835b6bf66ac304427c1b42230f0e5733cec143bc` |
| 受信反代 / Trusted proxy | 390 | `e00d7e391ca4487bb3a146301c98b862be3c17680c2719cc89720be6bd357217` |
| 受信反代 / Trusted proxy | 1100 | `2a8b9d64d6f039d68c8fcc4bfbf8fb744c4d793e405d87ef0d7fd428ee7e1886` |

`heartbeat-management-dir` 指向隔离输出，完成报告为 `live-*/report.json`。 / The workspace pointer `heartbeat-management-dir` identifies the isolated outputs. Completed reports are `live-*/report.json`.
