# Zahir 第六轮设计 / Provider updates and publication, round six

## 目的 / Intent

在本地 main 启动点 `c837250fc59e9aa6b8cc907c7b03948e36725434` 上回答三个问题。一次更新真正创建多少实例、哪些授权和状态保留下来、读尾有多少时间在等发布。为维护者留下可重放的原始证据和可揭露错误计量的测试。后续 main 的变化另列。上轮估算和丢失的原始数据不参与本轮统计。

Use the pinned local main to measure constructed instances, retained authority and state, and the contribution of publication waits to slow reads. Preserve replayable evidence and falsification tests. Track subsequent main drift separately. Historical estimates and missing evidence carry no statistical weight.

## 路径选择 / Approaches

1. **保留生产实现，交付测量能力。用户已选择。** 第 16 组是唯一合格组。同步起跑时，千行全变在两种挂载下各 450 个诊断读均读到旧批。逐请求扣除目录等待再重排，两个尾分位变化均不足 1 微秒。写锁内唤醒能命中等待。保留现有原子发布协议，记录该负载不代表所有到达时刻。代价是本轮没有生产加速。
   **Keep production, deliver measurement. Selected by the user.** Only series16 qualified. All 450 diagnostic reads per mount saw the prior batch at 1000 full edits. Reranking after removing directory acquisition changed both tails by less than a microsecond. Triggered readers did observe waits. Keep the protocol and limit conclusions to measured arrivals. No speedup claim.
2. **追加读侧实验。** 映射和响应准备占慢读约 95%–97%。错峰读取可区分树访问、映射和调度，需要新的负载与重新预注册。列为下一轮首选。
   **Extend read experiments.** Mapping and response preparation account for about 95%–97% of slow reads. Staggered arrivals and more detailed tree and scheduling measurements need fresh preregistration. Prioritize this next.
3. **复用预检构造。** 单项与千行全变补丁分别构造 2 和 2000 个对象。复用可能减少写成本，但必须重新证明凭据、策略、版本及持久化后的输入一致。没有证据显示该方案能改善本轮读尾。暂不实施。
   **Reuse prepared providers.** Single and full patches build 2 and 2000 objects. Saving work demands fresh proof across credential, policy, version and persistence changes. The current data do not establish a read-tail benefit. Defer.

## 交付边界 / Deliverables and boundaries

- 生产 Rust、配置协议和授权保持不变。维护现有 Core、Capability、OwnerRef、作用域、签发树、过期、耗尽、回滚、错误优先级与通知约束。没有候选二进制或候选差异。任何后续事务、锁序或授权变更另行设计并取得批准。
  Keep production Rust, configuration and authority intact, including ownership, scopes, issuer identity, expiry, exhaustion, rollback, error precedence and event semantics. There is no candidate binary or candidate diff. Transaction, lock ordering and authority changes require separate approval.
- 在 scripts 下交付 Python 标准库的 R6 v1 日志校验、逐读重排、同版配对及变异测试，保持旧 DELTA 消费入口。公开输入为诊断副本输出的 R6 JSON 行或完整组目录，失败返回非零。完整原始工具、命令、独立诊断补丁和本机重采封装存放在持久证据目录。版本控制中只保留可移植部分，禁止写死实验机路径、密钥或引入常驻探针。
  Ship a standard-library R6 v1 Python reader, per-request reranking, A/A analysis and mutations under scripts. Preserve the DELTA reader. Accept diagnostic R6 JSON lines or a full group directory and fail closed. Archive all lab tools, command records, detached diffs and local reacquisition outside target. Track portable tools only. No machine paths in tools, secrets or permanent probes.
- 实服复用 qa/channels/measure_search_publication.py 的本地合成配置、授权连接和四客户端，在独立入口覆盖 noop、路由、单项、全量。同一进程内比较全部 ID、顺序、版本向量、有效载荷摘要、cursor 和客户端时间。修正 qa/channels/webhook_provider_lifecycle.py 的合成模式选择响应及 ChannelInstance 集合断言。核对稳定 ID、类型、正版本、重复项和 channels.list，仅限 QA。复验 Webhook、飞书和现有网络、授权路径。
  Reuse the local Search fixture and four authorized clients in a separate entry for noop, route, single and full updates. Validate IDs, ordering, version vectors, digest, cursor and client intervals. Update only QA mode selection and ChannelInstance checks against channels.list, including stable IDs, type, positive revision and duplicates. Recheck Webhook, Feishu, network and authority.
- 更新架构与定位文档，交付双语计划和报告。引用相邻持久目录 zahir-provider-incremental-lab/evidence 的 SHA256SUMS 和命令索引，保留所有排除组。补充验证使用独立目录及清单，不修改已封存证据。
  Update architecture and feature references, deliver bilingual plan and report. Reference the sibling evidence inventory and command index, retain exclusions and seal follow-up verification separately.

## 测量与校验 / Measurement and validation

1. 分开工厂调度、成功、失败、临时对象、复用、注册、撤回、树代次、令牌、目录 revision、通知和清理。直接应用和持久补丁分开。按真实提交顺序重放全覆盖与独立补丁，拒绝批内混合。跨 Facade 的首代同名内部租约仍互认，外部影响未知。持久化失败可逐项撤销。将两项作为独立限制报告。
   Separate dispatch, construction, failures, temporary instances, reuse, installs, withdrawals, generation, tokens, revision, notifications and cleanup. Separate direct apply and persisted patches. Replay replacements and patches in commit order. Report foreign initial lease recognition and per-item revocation after failed refresh separately. External reachability remains unknown.
2. 采用冻结的 gates.md、measurement.md、intervals.md。规模 1、100、1000，双挂载，5 次预热和 30 次采样，5 对独立 A/A，诊断单列。最近秩，30 样本的 p99 为最大值。每次读先扣所有目录获取区间或其与写锁持有期的交集再重排。树访问另列。主指标是千行全变 describe 返回的 p95/p99。两挂载均减半才支持等锁主导。强制唤醒只检验灵敏度，客户端在途不能证明服务端等锁。
   Honor the three frozen records. Run sizes 1/100/1000, two mounts, 5 warmups, 30 measured, five independent A/A pairs and separate diagnostics. Nearest-rank p99 of 30 is the maximum. Rerank after subtracting either directory acquisitions or their intersection with writer holds per request. Separate tree costs. Require both describe tails to halve on both mounts at 1000 full edits to support dominance. Triggered controls show sensitivity only. Client overlap cannot prove server waits.
3. 验收包括损坏日志负例、合格组重新计算、全部证据哈希、原始回归和新工具测试。既有失败保留原始错误、重试和适用范围。交付只在本地分支。工具模块拆分、命令形式与表格排版由实施者决定，要求从报告可定位可执行入口和原始数据。
   Verify malformed logs, recompute the eligible group, validate every file hash, retain original regressions and test the shipped tools. Preserve failures, retries and scope. Deliver on the isolated branch only. Module split, CLI spelling and table layout remain builder decisions. Link executable entry points and raw evidence from the report.
