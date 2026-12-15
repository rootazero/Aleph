/skill:brainstorming

# Aleph · Zahir 性能优化第九轮 / Round 9
## Gateway 成功响应复用 Value 的实服验证 / Gateway response ownership and service latency

从启动时最新的本地 main 开始执行本文件。按下列审批点分阶段推进。先证明两种实服条件可控、跨轮积压可判、A/A 噪声可复现，再决定是否实验 E。任何一步证据不足，保留原版 A，交付已验证的反例、测量与剩余不确定性。

> 中间件返回后，在响应字节、授权、生命周期和发布确认语义完全不变的条件下，把已有 serde_json::Value 移入 JSON-RPC 标准成功信封，能否在两种独立可控的优化版真实服务条件下同时稳定降低单读 p95 和 p99？

Start from the actual local main. Establish two separately controllable production conditions, a backlog-aware version check and fresh paired A/A baselines. Require explicit approval before testing ownership transfer. Keep A if the evidence falls short. Preserve exact bytes, authorization and publication acknowledgements.

## 一、起点与授权 / Baseline and approvals

### 1. 固定起点

本提示提交前已同步的 main 为 `e25975f62f22d07538549fd34591574212451034`。核对以下提交的祖先关系、后续 main 漂移及其对测量的影响。不得回退到历史 SHA 代替当前起点。

- 第八轮从 9121bfd641619fd6eeb683d20d4e26bacf0f5145 到 91c10e23af977470e596e53ca5181dcf6ccef303，生产代码净变化为零。已合并并清理任务工作树。
- 远端同步前为 9b4680d629501444657f6cbc3a170be1f0bda725，涉及 MCP 租约、工具捕获和模式性能。旧测量无法证明新版本的开销或时序。检查最新源码、依赖和诊断补丁。
- 第七轮交付 54b7491d5c3cc9d558f5d0ba8f468b3638bda0b1。历轮证据只读。

核对 git status、worktree、双向提交差异、plugins 和 skills 的 gitlink 与实际 HEAD、干净度。记录主仓与嵌套检出的完整 SHA，实验中固定起点，交付时另报 main 漂移。

在仓库根创建独立工作环境。重名时三者统一加唯一后缀。

- 工作树 `.worktrees/zahir-gateway-value-reuse`
- 分支 `codex/zahir-gateway-value-reuse`
- 持久证据 `.worktrees/zahir-gateway-value-reuse-lab`

只在本轮本地分支提交，最终保留工作树和分支供我审阅。不合并、不推送。不得修改其他任务的分支、工作树、未提交内容、构建、进程或封存证据。

### 2. 流程和停止点

遵循 AGENTS.md、子系统路由和架构红线。使用 poteto-mode、全部适用的 principle 技能和 Superpowers。记录各原则如何影响选择。中文回复，英文代码注释，中英双语文档。若选择 DeepSeek，只使用 Flash 系列。

1. 先读第十节全部参考资料和当前源码。复验第七、八轮清单与回放，建立原版 A 的环境、构建和回归基线。仅做只读调查、原版构建与测量、隔离诊断及反例。
2. 先用 brainstorming 设计实服条件，至少比较两种成对方案和保留 A。用优化原版运行可行性验证，交代每种方案改变什么、保持什么、如何反证。再提出跨轮判定和独立校准协议。编写双语设计文档，经独立只读设计审阅，展示证据、风险、替代方案与停止条件。请我明确批准两种新条件、判定规则和统计门槛后，才把它们用于正式校准。
3. 用 writing-plans 写第一阶段双语测量计划，确认后按 TDD 建立可回放判定器和基线。先做负例，再验证真实 A 和 A/A。无法建立两种条件、不能证明版本归属或 A/A 不合格，停止 E，完成仍适用的原版回归、独立终审和报告。不得为了继续实验放宽规则。
4. 只有两种条件、版本判定与独立校准全通过，才展示冻结的逐项噪声、推翻条件和最小 E 设计，更新设计并复审。向我单独申请 E 和最终实服判据的明确批准。第七、八轮批准不延续。本提示本身不授权实施 E。获批后用 writing-plans 补充第二阶段计划，由我确认后按 TDD 实施。重大结构、权限、锁序或事务变更须另行确认。
5. 完成适用的实验、回归和独立终审。授权使用独立只读审阅代理，设计与终审均分协议、授权、事务与生命周期，以及性能、统计与因果推断两个方向。主会话逐条复核处置，单一写入者，不得让多个代理并发写同一工作树。

### 3. 实验环境

使用本地合成数据和授权连接。

独立隔离

- HOME
- ALEPH_HOME
- TMPDIR
- 端口
- 构建目录
- 配置与持久化目录
- 可信测试夹具

使用短路径私有临时目录。

macOS 可信夹具使用用户私有目录，核对签名与清单。

不访问外部 Search，不使用或记录真实凭据。

原始数据放在工作树及 Cargo target 之外的持久目录。

记录

- OS 与文件系统大小写
- CPU、内存
- Rust、Cargo 和依赖实际启用的特性
- Cargo.lock
- 构建参数
- 线程数量与栈大小
- 调度优先级
- 同期负载
- 内存压力与换出情况

## 二、第八轮结论与第九轮先决条件 / Evidence and prerequisites

### 第八轮到底证明了什么

- 真实优化诊断服 A 的 1,000 行样本帧长 563,139 B。独立统计的中位数为重建 42,009 次分配或重分配，申请 4,859,300 B，线程 CPU 907.02 µs。编码 CPU 443.06 µs，复制树和原响应析构 CPU 分别为 457.96、493.15 µs。重建前至两棵树释放后的外层墙钟 2,325.33 µs，不含发送与客户端解析。申请字节不能当作常驻内存，分段中位数不能相加外推读尾。
- 标准成功出口在 serve_with_context 后执行 serde_json::to_value(&response)，再插入同级 traceparent 和编码。现有 serde_json 1.0.154 启用 raw_value 等特性，未启用 preserve_order。重新核对当前构建。经典 WS、Web v1 和本机 IPC 的方法准入不同，直接序列化、缓存回放、目录重派发、早拒绝、错误及内部 to_vec 分开追踪。旧实验中携带参数内 traceparent 的严格 describe 会拒绝未知字段。不要通过放宽参数来造成功样本。
- 历史 default/extra 来自内部 ProjectionHost 夹具。生产启动会 mount_channels，即使没有实例，仍注册 aleph/gateway/channels 和类型，且同一发布者负责 confirmed_write。删除绑定、截掉行、拆分发布者或换第二个 Host 均可能改变确认与可见性。P 关闭或打开诊断时 Operator 各有 1,040 行，均有服务与 19 个类型，cursor 9，Search 初版 10。相同行数、同一开关的两个值、单个 P 或两套探针都不足以证明两种合格条件。
- 第八轮按设计前置条件停止，E 从未实施。四个端到端收益、隐藏克隆、回退和可保留性均未知。P 探索性四对 2,400 读，实际 p95/p99 为 9.943/12.638 ms，计划口径 11.278/15.488 ms，1,523 次偏差超过 1 ms。第五对首臂 aaL-4-0-A 完整保存 423 帧，第 10 轮三读都为版本 21，旧模型只允许 22/23，前一写在途约 810 ms。客户端当时只给出 [21,23] 的必要界限，不能仅由此证明合法或违规。四对的 5.64%/7.51%、五对无写的 4.25%/5.29% 及据此算出的 11.28% 均不得用于准入。

### 第一步，重新定义两种生产条件 P0、P1

先读生产装配、身份、Channel 发布与确认链，列出实际可控变量。优先验证一对假设，保持同一套生产装配，在独立服务实例中分别用 0 与 128 个由正式配置管理的本地合成 Channel 实例。两臂始终保留 Channel 服务、类型、绑定和确认，主测期间 Channel 稳态。通过真实注册表、已发布实例、完整 describe、Channel 过滤及 channels.list 证明数量、身份和生命周期，不接受只写配置、被剔除的 disabled 条目或外部平台连接。若 128 不可安全实现，在看 E 前比较另一可实现的规模或另一个独立可控生产维度，记录选择理由。上述数值只是待证方案。

每个条件从全新进程分别建立、撤销、重建，交换起跑顺序。记录运行参数与差异白名单、进程身份、真实绑定和来源、所有者、角色及可见域、完整有序行及每项摘要、版本与 cursor、资源代价和背景活动。证明仅改变预注册的生产因素，授权策略、读写路径、相同角色下 Search 行及业务载荷相同，意外行差异或无法解释的顺序变化须调查。对随机 trace、动态序号、跨进程无序域保留原值并提供独立可复核的比较规则。不得通过排序或删除字段掩盖协议差异。

在两个条件下分别做成功发布、重映射、并发更新、失败、重试、授权撤销及写后立即读取，验证实际发布版本、确认目标和读回一致，确认前后边界明确。验证零实例仍接收后续实例发布。区分 Search 绕开 Channel 等待与 Channel 实际确认。确认条件确实能改变约定生产状态，说明与用户负载的关系和外推限制。若只能制造标签差异，或需改权限、事务、生产开关或绕过确认，停在 A，报告缺口。禁止把 P0/P1 重命名成旧 default/extra。

### 第二步，建立能处理任意跨轮积压的判定器

1. 先用封存数据重现 21 对 22/23 的失败。新入口版本化，旧回放仍逐表一致。将计划轮号、写请求 ID、发送次序、提交次序、发布、确认、可见性和读 ID 分开建模。用同进程单调时钟标明可证的偏序和时钟误差。ACK 顺序、补丁 diff.old_value、cursor、轮号、100/101 交替值均不能单独标识提交。
2. 从预写与全部实际有效提交维护可审计的版本账本。优先用现有服务回执、事件、独立写前后核验和完整有序 ID、每行版本、内容摘要、状态及归属证据。证明版本唯一、同一提交整批可见、未变项保留、失败及 noop 不推进。处理全局版本跳号、重复内容、并发重排、重启和回滚。若新增观察请求会改变负载，先量化并冻结对称开销。无插桩主测必须靠同次运行证据独立可判。
3. 对每个实际读取，用读发起前已确认的可见写给出下界，用读取完成前可能发生的提交给出上界。枚举符合依赖、发布及可见性约束的完整批次，验证整个历史存在一致的合法顺序。检查读后读和写后读、授权世代及版本一致性。输出唯一可证、证据不足、明确违规及相应证据。禁止把区间内任意整数当合法，禁止借另一个诊断进程补证。无法唯一恢复必要顺序或归属时保留原样并停止保留判定。
4. 定义 k = 观察批次提交序号 − 计划关联写的实际提交序号。分别标注 k = −1 的前一批、k = 0 的本批、k < −1 的更早批次和 k > 0 的后续批次，单列分布及积压长度。主指标含全部自然读，积压不删、不改关联写、不强塞进相邻批。预注册固定构成对照。保留前一批与本批各 50% 的经验分布敏感性分析。若有跨轮批次，另用独立 A 校准冻结覆盖全部可判层的共同权重、分层和最低支持量，两臂用同一套权重。不得看 E 后合并稀疏层或将无支持层赋零权重。必要层缺失、出现无法覆盖的新层或结果方向冲突均不得保留。明确与第八轮遇非相邻即停的区别，请我事先批准变更。
5. 判定器先用小规模可穷举历史作独立对照，再做受控延迟与自然错峰。至少包含合法积压多轮、关联写后继可见、同值不同代、乱序 ACK、确认后仍旧、未来版本、混批、漏行、多写相撞、失败后恢复、重复事件和表面合法但整体无解的反例。保留旧数据上无法唯一判断的结果。任何正确性错误立即停止，不得当成环境噪声重跑消除。

### 第三步，独立 A/A 校准

对 P0 和 P1 分别重新估计 T、冻结时间表、验证判定器覆盖和双尾稳定性。校准前写明 A/A 自身可接受的误差、支持量、半段漂移、前缀稳定性与不可判定规则，说明选择依据，不能要求相同二进制有方向性胜出。先取独立试点确定设计，正式噪声组、候选初筛、正式、复测噪声与复测不得共用进程或样本。第五节门槛须先获批准。缺失任一条件或任一尾的合格校准就停止 E。

### 1. 第七轮已经确认的事实

Gateway 公共分发出口在中间件返回后，将已有 Value 的响应
再次构造成 Value，加入 traceparent，随后编码。

第七轮使用真实服务器取得的合成千行载荷，在独立优化夹具中
测量了该步骤。

固定成功载荷省略了 traceparent。

| 返回行数 | 再次构造 Value 的分配调用 |
|---------:|--------------------------:|
| 1        | 51                        |
| 100      | 4,209                     |
| 1,000    | 42,009                    |

千行固定载荷结果

| 项目 | 实测结果 |
|---|---:|
| Value 构造 | 0.806 ms |
| JSON 编码 | 0.434 ms |
| 析构 | 0.463 ms |
| Schema 独立克隆 | 0.168 ms |
| Schema 分配调用 | 8,001 |
| Value 构造分配量 | 4,859,300 字节 |

旧实服采用未优化 QA 构建。

内部 to_vec 完全不经过本轮要研究的公共响应出口。

上述数字只能用来提出假设。

不得直接换算优化实服的端到端收益，不得将固定载荷的分配次数
直接视作真实服务器的分配次数。

### 2. 第七轮候选结论

| 版本 | 方案 | 结论 |
|---|---|---|
| A | 原始实现 | 保留 |
| B | 直接构造最终响应行 | 联合初筛失败，撤回 |
| C | 枚举静态字符串转换 | 联合初筛失败，撤回 |
| D | 精简资源描述符 | 完整描述符消费者反例，停止 |
| E | 转移已有 Value 的所有权 | 尚未实施，本轮研究 |

第七轮生产代码净变化为零。

B 在默认挂载 p99 五对全胜，中位比 0.8632。

但固定新旧批次构成后只有三对胜出，其他三个主指标也未达到
联合门槛。

这个反例必须保留。

不得只凭单一挂载、单一分位数或自然构成变化得出优化成立的结论。

### 3. 到达计划与调度证据

第七轮千项全变、一写三读

- 同步起跑 6,000 次读取全部观察到旧批次。
- 错峰读取 6,000 次中有 2,282 次观察到新批次。
- 计划发起偏差 p95 约 5 ms。
- 从实际发起和计划发起分别计时，会改变尾延迟判断。

真实 Gateway

- 同步 300 次读取全部观察到旧批次。
- 错峰 300 次读取有 113 次旧批、187 次新批。

上述结果说明同步起跑不足以覆盖真实发布窗口。

不得将新旧批次构成、读者重叠程度、到达偏差或者调度变化
算作候选代码收益。

### 4. 本轮限定范围

本轮只比较

A 为当前原始实现。

E 只消除标准成功响应中已有 JSON Value 的二次构造。

优先研究最小的独立候选。

沿以下源码追踪真实调用链

- src/gateway/server/connection/mod.rs
- src/gateway/server/connection/rpc.rs
- src/gateway/server/connection/rpc/directory.rs
- src/gateway/server/connection/dispatch.rs
- src/gateway/protocol.rs
- src/gateway/trace_context.rs
- src/gateway/middleware/mod.rs
- src/gateway/handlers/voice_turn.rs

重点核实

- process_request_with_context
- serve_with_context
- serde_json::to_value(&response)
- traceparent 插入
- JSON 编码
- 响应发送
- 幂等回放
- 提前返回及错误分支

先确认 WS、IPC 和其他入口分别经过哪些路径。

不得假设所有 Gateway 请求都经过同一个出口。

优先考虑只消费标准成功响应的 jsonrpc、result 和 id。

错误和非标准组合保留现有路径。

查清 serde_json 实际启用的特性及其对键序的影响。

证明候选没有深克隆，也没有把原有工作简单转移到另一个阶段。

禁止

- 修改授权和可见性契约
- 修改 JSON-RPC 协议
- 修改 Capability 发现逻辑
- 修改原子发布结构
- 修改 Search 持久化事务
- 将第七轮 B、C、D 与 E 叠加
- 预设缓存、依赖、线程或后台机制值得引入

## 三、先证明语义完全等价

### 1. 字节级对照

以原版 A 为字节级对照。

固定请求、响应和测试 trace 上下文，逐字节比较

- 完整响应
- 键序
- 长度
- 转义
- 字段存在性
- 字段类型
- null 与缺失字段
- traceparent 的同级位置

不能只比较反序列化后的 Value 相等。

实服随机 trace 单独验证传播、父子关系与格式，不得通过
删除 trace 字段掩盖差异。

覆盖

- ID 缺失
- ID 为 null
- 空字符串 ID
- 零
- 数字 ID
- 字符串 ID
- 其他可达的 ID 类型
- result 为 null
- 空结果
- 嵌套结果
- 大型结果
- error.code
- error.message
- error.data
- result 和 error 同时存在
- result 和 error 同时缺失
- 非法请求
- 通知
- 提前拒绝
- 超时
- 取消
- 重试
- 幂等命中及冲突

单独核对

- ID 缺失时的 null 语义
- 无效 traceparent
- 新根 trace
- 现有 trace 的传播
- traceparent 的同级位置
- voice 响应字节预算边界
- to_value 失败回退 null
- 编码失败回退空字符串

对于不可达分支，提供源码依据或者隔离故障注入。

不得为了优化改变现有错误行为。

### 2. 状态与授权契约

Rust Core 独占应用状态和授权。

保持 Capability 发现、调用和替换契约，以及共享 Panel 与宿主边界。

覆盖

- Operator
- Member
- 受限调用者
- 未授权调用者
- 授权轮换
- 降权
- 停用
- 重绑

保持

- 签发树
- OwnerRef
- LifetimeScope
- VisibilityScope
- 两类 nonce
- 陈旧令牌检查
- 完整预检
- 失败回滚
- 版本耗尽
- 错误优先级
- 通知
- 生命周期
- 完整已提交批次
- 写后可见性

保留 Channel 发布确认、重映射和重试。

cursor 不等于目录 revision。

不得发生部分发布、旧授权复活、错误复用、遗漏更新或者
成功后读回过期状态。

不允许通过缩减字段、跳过校验、改变错误语义获得性能收益。

### 3. TDD 与反例

先用变异让校验失败，再验证正例。

至少包括

- 改变键序
- 缺失字段
- 错误 null
- traceparent 位置变化
- ID 类型变化
- error.data 丢失
- voice 字节预算差一
- 错误优先级变化
- 任意一行丢失
- 错误批次
- 旧令牌放行
- 幂等响应错配

任何协议、授权、顺序或完整性差异立即淘汰候选。

## 四、预注册与实验协议

### 1. 冻结实验设计

在看候选结果前，冻结并校验

- 假设
- 反证
- 主次指标
- 独立实服保留门槛
- 工作负载
- 两种生产条件
- 连接布局
- 到达计划
- 随机种子
- 测量边界
- 噪声与排除规则
- 失败处理
- 重试上限
- 停止条件

真实构建并启动优化版 aleph-server。

证明测量请求经过目标响应出口。

两种条件须符合第二节批准的独立生产定义。任一证明失败立即停止保留判定。禁止改用内部探针。冻结每个条件的启动清单、角色、身份、连接、观测和反证，区分试点与正式样本。

### 2. 主测工作负载

同一真实 Gateway 服务进程内

- 1,000 个互异 Search 后端
- 全量有效变化
- 一写三读
- 自然错峰
- 授权 WebSocket 连接
- 单次 Search namespace 过滤发现

主指标的测量边界

客户端实际发起请求，直至收到完整响应并完成解析。

分别报告四个主指标

1. P0 p95
2. P0 p99
3. P1 p95
4. P1 p99

四项必须联合通过。

另外分别报告

- 从计划发起时刻至完成
- 从实际发起时刻至完成
- 同步起跑
- 无写入基线
- 自然新旧批次混合
- 固定新旧批次各半
- 旧批次独立分布
- 新批次独立分布

各臂共用原版独立校准后冻结的到达计划。

建议沿用第七轮校准方法

每种生产条件独立预热 5 次，再测量 30 次原版写入。

取写入耗时中位数 T。

按以下 T 比例循环均衡预排

- −10%
- 5%
- 40%
- 85%
- 96%
- 99%
- 100%
- 102%
- 110%
- 150%

到达时刻独立于前一个请求的完成时刻。

禁止根据候选实际耗时重新移动读者到达计划。

记录全部

- 预定发起
- 实际发起
- 服务端进入（诊断）
- 完成时刻
- 大于 1 ms 的发起偏差
- 积压
- 漏发
- 超时
- 错误

受控交错单列，不混入自然到达样本。

合成分布不得直接外推为线上分布。

每进程使用四条独立、已授权经典 WS，一写三读。先预写 99，100/101 交替并验证恰好 1,000 项有效差异。建议写间隔 max(3T, 80 ms)，按轮次和读者序号均衡取偏移。各臂共用本条件的 A 时间表，不等待上轮完成。保留所有积压、未完成及超过窗口的请求。按第二节另列跨轮层及全层固定构成。无插桩主测无法直接观察的服务端字段标为未知，在诊断臂另证。

### 3. 辅助矩阵

分别覆盖规模

- 1 行
- 100 行
- 1,000 行
- 空结果

覆盖

- 小型 RPC
- 大型嵌套响应
- 错误响应
- voice 字节预算边界
- 相同配置
- 语义等价配置
- 无关设置变化
- 仅路由变化
- 单项变化，首、中、尾轮换
- 全量变化
- 新增
- 删除
- 启停
- 合成凭据变化
- 私网策略变化
- 失败恢复
- 同键并发补丁
- 异键并发补丁

分别测量

- 一写一读
- 一写多读
- 多写多读

多写按实际提交顺序回放。

Channel 使用 0、1、16、128 个实例。

分别验证

- Search 过滤
- Channel 过滤
- 全量 describe
- channels.list

不能将 Channel 发布确认等待算成 Search 目录锁等待。

单独复核历史机制

- 直接应用实际构造 0/1/N
- 持久化补丁实际构造 0/2/2N
- 未变项身份、健康、版本和租约
- 单次有效提交、revision 和通知
- 跨 Facade 首代同名 BackendLease 内部互认
- 持久化后刷新失败时的撤回行为

后两项保留当前基线差异和外部影响不确定性。

不借本轮改变事务或授权契约。

### 4. 构建与诊断

原版 A 和获批且满足准入条件的候选 E 分别构建

- 同参数优化无内部插桩版本
- 独立优化诊断版本

使用同一依赖、锁文件及构建参数。

所有构建结束后再进行正式计时。

主测只比较无内部插桩的优化真实服务器。

诊断只用于隔离实验副本或测试。

固定载荷分别测

- 有 traceparent
- 无 traceparent
- Value 再次构造
- 分配次数
- 分配字节
- JSON 编码
- 析构
- 完整外边界
- 小载荷与大载荷

每次读取至少记录

- 构建哈希
- 进程 PID
- 运行编号
- 连接
- 读者
- 序号
- 关联写入
- 预定发起
- 实际发起
- 完成时刻
- 观察批次
- 版本向量
- 完整有序 ID
- 行数
- 长度
- 摘要
- cursor
- 异常和超时

诊断版本另行记录

- 服务端进入（诊断）
- 排队与唤醒
- 早期查找
- 授权和过滤
- 映射
- 状态合并与重试
- 响应构造
- traceparent
- JSON 编码
- 响应发送
- 析构和清理

区分

- 客户端在途
- 服务端在途
- 真实等锁
- CPU 执行
- 调度暂停

只能使用同进程单调时钟或者具有明确误差界的时钟关联。

禁止相减未同步的时钟。

记录 CPU、RSS、内存压力、插桩开销。

嵌套阶段分别给出包含时间和独占时间，保留未解释余量。

候选删除的阶段标为缺席。

旧日志缺少的字段标为未知。

不得伪造零值。

### 5. 日志正确性与因果分析

逐个校验

- 进程身份和二进制身份
- PID 与 RSS 文件配对
- 重复 JSON 键
- 缺失记录
- 重复记录
- 串运行
- 串读者
- 时间乱序
- 计划和实际错配
- 写者提前发起
- 负 CPU 时间
- 错误响应长度
- 错误批次
- 错误 ID
- 错误版本
- 错误摘要
- 错误 cursor
- 错误确认序号
- 假竞争
- 重复扣除

保留正向样本和变异反例。

兼容既有合法日志，或明确采用新的版本入口。

若继续研究等锁，沿用第七轮方法。

对同一个请求的原始耗时 D

W 为实际等待区间并集。

O 为读窗口与写持锁区间的交集并集。

逐请求分别计算 D−W 和 D−O，再重新排序后计算分位数。

分锁分层，区间重叠去重。

这些结果仅属于敏感性分析。

不得将不同阶段的分位数直接相减。

禁止使用累计占比、单独微基准或者一写三读总时长推导单读收益。

必须设置相同授权、结果与载荷下的独立机制对照。

## 五、统计门槛与停止条件 / Statistical gates

以下延续第八轮设计的严格门槛，按 P0、P1 分开应用，在看候选数据之前复核并获批。

### 1. 样本、配对与稳定性

- 每个辅助格至少预热 5 次、正式 30 次。30 样本最近秩 p99 即最大值，不能据此声称稳定。主测、A/A、复测噪声、同步、无写均每个独立进程预热 5 轮、正式 400 轮，每个一写三读进程 1,200 次正式读取。样本不足或尾部不稳定停判。
- 每个条件先独立 5 对新进程 A/A，获批后初筛 5 对，正式 20 对，另取 5 对 A/A 重测环境噪声，再以 5 对全新进程独立复测。A₁、A₂ 标签固定，物理顺序和条件顺序逐对反转。保存每轮、每进程及合并结果，只以独立进程对推断。使用不同阶段的新 PID 及启动身份，不跨阶段借样本。
- 各进程内先算最近秩分位数。固定构成用各层经验分布的冻结加权和，取达到分位的最小值，不平均各层分位数。对候选报告前 100、200、400 轮及前后两半。四项在 200、400 轮和两个半段的配对中位比均须小于 1，200 与 400 轮中位比相差不超过 0.05。完整自然分布与约定的固定构成分别满足联合胜数、幅度、区间和稳定性。报告各层样本数、共同支持及全部跨轮读。
- A/A 的校准噪声定义为各条件、各尾、各构成的 median(abs(A₂/A₁−1))。不得用 E/A 复测差异估噪，不套用旧 P、无写组或内部探针噪声。正式判定待第二批独立噪声取得后再核定，任何一批不合格都不能保留。

### 2. 胜平负

令 r 为候选 E 耗时除以原版 A 耗时。

- r < 0.99 为胜
- 0.99 ≤ r ≤ 1.01 为平
- r > 1.01 为负

双条件、双尾四项分别统计。

初筛每项必须至少胜 4/5。

任意一项初筛失败，停止该生产候选，不进入正式保留主测。

正式主测每项必须至少胜 16/20。

独立复测每项必须至少胜 4/5。

### 3. 改善幅度

实服 A/A 噪声采用配对比偏离 1 的绝对值中位数。

正式及复测各项的中位改善均须满足

`1 − median(r) ≥ max(10%, 2 × 冻结的实服 A/A 噪声, 2 × 独立复测 A/A 噪声)`

对独立进程对使用 10,000 次配对自助重采样。

候选与原版耗时比的 95% 区间上界必须小于 1。

冻结随机种子。

不得套用第七轮内部探针的历史噪声数值。

不得在看到候选数据后降低门槛。

报告

- p50、p95、p99
- 每个进程结果
- 合并结果
- 范围
- 胜平负
- 配对效应量
- 不确定性
- 新旧批次构成
- 固定构成结果

固定构成必须支持候选收益。

主测缺少必要批次时明确标注不可判定。无写、同步和受控交错按各自预注册的对照口径单独报告。

### 4. 回退门槛

以下项目的中位回退不得超过 5%

- 写入 p95
- CPU
- RSS
- 同步读取
- 相邻 RPC

不得新增协议错误、授权错误、响应遗漏、完整性错误或失败读取。

相邻路径必须使用真实服务验证。

不得用大载荷收益掩盖小型 RPC 的明显性能回退。

### 5. 环境干扰与停止

记录其他构建、CPU 负载、内存压力和换出。

遇到下列情况，保留完整原始组，按预注册规则整组排除并重跑

- 观察到 cargo/rustc 编译竞争
- 换出页增长
- 严重内存压力
- 其他预先定义的不可比条件

预先设定重试上限。

不得单独删除慢请求或事后剔除异常值。

不能证明稳定改善时，明确报告不确定。

任何未过门槛的候选都必须

1. 保存完整 diff。
2. 保存源码和二进制哈希。
3. 保存原始数据和失败结果。
4. 记录淘汰原因。
5. 撤回生产改动。
6. 重新执行最终原版验证。

允许只交付测量工具、测试、反例和研究结论。

预注册时固定 Python 版本、随机种子和分位算法。建议沿用 Python 3.14 Random(20261215)，每阶段重置，依 P0、P1 顺序分别抽独立进程对索引，条件内两尾及所有构成共享索引。按最近秩取配对中位比的 2.5% 和 97.5%，小样本区间仅作联合筛选。单位工作服务端 CPU 和峰值 RSS 分列，相邻 RPC 及小型 RPC 按方法与两尾分别检查 5% 限制。环境问题整对重跑最多两次，保留首次原始组与原因。禁止用重跑替代正确性错误、版本不明、缺层、漏发或数据丢失。

## 六、完整回归与真实服务验收

### 1. Core 全库

当前原版和最终版本分别执行

~~~sh
RUST_MIN_STACK=134217728 cargo test --locked -p alephcore --lib -- --test-threads=8
~~~

随后清除 RUST_MIN_STACK 和 RUST_TEST_THREADS，使用默认栈、
默认线程再次完整运行。

分流 stdout 和 stderr。

每份完整日志分别执行

`python3 scripts/check_core_regressions.py core <log> --platform macOS`

其他平台使用实际平台，并列出未验证范围。

保留

- 首次失败
- 原始错误
- 退出码
- 隔离复现
- 同一二进制重试
- 各配置差异
- 忽略项

不得放宽断言、扩大超时或者增加忽略项来获得通过。

### 2. 合并基线已知问题

第七轮合并后的历史基线

9121bfd641619fd6eeb683d20d4e26bacf0f5145

重新编译的 Core 测试二进制 SHA-256

9cdd967fc9935f44ecfb342ee17c4fe9188e8b9b9dae676850fc997c98b89926

在区分大小写 APFS、128 MiB 栈、单线程下

- 22,179 通过
- 0 失败
- 45 默认忽略
- macOS Core 70 项回归通过

不能据此宣称默认环境全绿。

以下问题须分开复核。

① 默认栈溢出

builtin_tools::sessions::send_tool::tests::
sessions_send_inside_the_harness_spawn_carries_the_requests_origin

默认栈隔离运行发生栈溢出，退出 134。

8 MiB 栈隔离运行通过。

② 文件系统大小写

utils::paths::tests::
directory_layers_skills_obey_boundary_and_nearest_first

普通 macOS APFS 上，实际返回 .claude/skills，
测试期望 .Claude/skills。

两个不区分大小写的卷均能复现。

区分大小写 APFS 隔离通过。

③ 并行项目绑定

gateway::handlers::projects_channel::tests::
the_scan_still_finds_the_conversation_among_many_unrelated_sessions

并行运行曾在 bind succeeds 断言失败。

之后两个项目工作区用例在共享测试锁上出现 PoisonError。

串行复测通过，根因尚未完全确认。

④ Memory 数据库初始化 I/O

memory::extensions::insert_helper::lifecycle::
raw_capture_registered_session_complete_respects_off_on_off

在不同数据库初始化阶段出现过 disk I/O error。

隔离测试通过，部分全库并行运行失败。

⑤ bash_exec EOF

builtin_tools::bash_exec::tests::
every_process_action_face_reaches_the_journal_resolver

曾出现 EOF while parsing a value。

⑥ 历史运行时安装事件超时

gateway::handlers::runtimes::tests::
test_install_failed_event_carries_stderr_field

⑦ 历史旧网络验收入口

qa/gateway_network_access.py:159

预期 restart_required，实际 applied。

旧网络入口和当前实时网络能力的契约差异须单列。

不得无证据认定上述问题由候选引起，也不得无证据宣称已解决。

补充配置不得覆盖默认环境失败记录。

### 第八轮复验补充

先复查第八轮报告和 X/delivery/FAILURES.md 中的完整原始失败、环境对照、空筛选、重编译和审阅处置。第八轮最终 128 MiB 栈、8 线程首跑 22,177 通过、2 失败、45 忽略，分别涉及 Unix socket 路径长度及文件系统大小写。短路径、区分大小写 APFS、128 MiB 栈单线程补充配置 22,179 通过、45 忽略，macOS 回归 70 通过。默认栈仍发生 sessions_send 终止。历史串行补测不得覆盖默认失败。保留并行 bind、PoisonError、EOF、旧网络入口与未复现项的未知性。

使用真正的 Git 检出。优先短路径、私有 HOME，ALEPH_HOME 与 HOME/.aleph 分离。检查 Seatbelt、签名夹具、Unix socket 路径和磁盘大小写。受控补测单独列出。记录编译进程与工具链版本探测的区别，按预注册判定。避免复用其他任务的 target。跨诊断副本核对源码、测试二进制、实际用例名、次数与产物身份，退出码 0 但零用例不算通过。用独立目录或强制重编。git apply --check 后仅在隔离副本应用，并验证目标 hunk 实际生效。包含第八轮 wire.patch、diagnostic.patch、补齐 provider_delta_matrix 的 pass3 补丁及所有历史适用补丁。

在同一真实服务进程内复现 X/qa/combined9。核实绑定设备上的经典 WS、Web v1、IPC 真实方法差异和角色。幂等首次、命中直出和冲突分别对照原版。经典 WS 对受限 voice 的拒绝不能代替真实 Web v1 合成边界。复测完整响应 1,048,575 和 1,048,576 B 成功边界、超出一字节的拒绝与预算预留，核对现行限制。按当前源码与服务取证，不硬套历史载荷。

补跑合并后的测量与租约回归。使用独立 Python 环境，模式范围测试补齐 tree-sitter 0.25.2 和 tree-sitter-rust 0.24.2。以下命令在仓库根、独立构建和测试目录中运行。

~~~sh
python3 -B -m unittest discover -s scripts -p 'test_measure_*.py'
python3 -B -m unittest discover -s qa -p 'test_mode_round2*.py'
python3 -B -m unittest discover -s qa -p 'test_zahir_provider_dual.py'
python3 -B -m unittest discover -s qa/project_cwd -p 'test_measure.py'
cargo test --locked -p aleph-mcp-provider -- --test-threads=1
~~~

### 3. 专项回归

按第七轮任务提示及第八轮计划中的完整验收清单执行。

至少包含

- Capability
- ProviderRegistry
- OwnershipTree
- ProjectionHost
- SearchHandle
- Gateway capabilities
- ChannelRegistry
- Memory 跨树
- 不同 Facade 和实例的租约验证
- Projection 示例
- provider_delta_matrix
- resource_timings
- discovery_matrix
- mounted_contention
- controlled_discovery
- Provider 第三阶段探针
- RPC 协议与授权
- traceparent
- voice 响应预算
- 幂等分发
- 项目目录相关 RPC

逐项检查诊断补丁适用条件。

执行 git apply --check。

注意第七轮 scripts/zahir_staggered/diagnostic.patch
依赖先应用 plain.patch。

运行 Python 自测、历史回放测试及变异测试。

执行

python3 scripts/capability_wiring_audit.py

python3 scripts/rpc_wiring_audit.py

cargo fmt --all -- --check

以及相关 Clippy。

### 4. 真实 Gateway

实际构建并启动优化版 aleph-server。

在同一进程中使用授权连接进行

- 千后端 noop
- 仅路由更新
- 单项变化
- 全量变化
- 并发配置补丁
- 并发发现
- 授权轮换
- 降权
- 停用
- 重绑
- 幂等命中
- 错误响应
- 小型相邻 RPC
- 大型嵌套响应
- voice 字节边界
- 项目目录相关 RPC

核对完整顺序、摘要、版本和 cursor。

Channel 0、1、16、128 实例分别验证过滤、全量 describe 和 list。

继续运行

- Webhook 签名与替换
- 飞书可信往返
- 当前网络实时启停
- 端口冲突
- 网络绑定
- 真实 Gateway 授权测试

客户端时间窗口只证明请求在途。

没有服务端直接证据的部分明确标示限制。

## 七、工程交付

在 docs/superpowers 下使用实际日期和唯一后缀创建

- specs/ 双语设计文档
- plans/ 双语实施计划
- runs/ 双语完整研究报告

更新相关架构及定位文档。

刷新相关 Graphify，并逐项核对源码。

持久保存

- 原始请求记录
- 原始结果行
- 命令和退出码
- 测量环境
- 构建参数
- 源码身份
- 二进制哈希
- 候选 diff
- 完整结果表
- 失败组
- 排除组
- 撤回记录
- 审阅及处置
- 复跑命令
- SHA-256 清单

在新进程中验证全部清单并重算回放表。

新建的回放入口必须考虑任务工作树清理后的可用性。

允许从已合并的主线检出及独立证据目录进行回放。

避免把已清理工作树的绝对路径作为唯一复跑前提。

分别统计

| 分类 | 文件数 | 新增 | 删除 | 净变化 |
|---|---:|---:|---:|---:|
| 生产代码 | | | | |
| 测试代码 | | | | |
| 测量工具及诊断补丁 | | | | |
| 文档 | | | | |

100 倍性能提升和代码量减半只作为长期远景。

不得为了追求数字破坏正确性、扩大耦合或引入不必要复杂度。

## 八、最终报告必须回答的问题

先答三个准入问题。P0/P1 依据哪些实服操作和反例证明独立可控且授权与发布确认一致？跨轮判定对历史 21、合法积压和真实违规分别输出什么，能否从无插桩原始记录独立复算？两轮独立 A/A 在各条件、尾部和构成下的噪声、支持、稳定性与最终门槛是什么？未进入的阶段明确写未执行及原因，未测收益标未知，不填零。

1. 公共响应出口是否确实重复构造了完整 JSON 结果树？

2. 在真实优化服务中，每种载荷实际产生多少分配调用、
   分配字节和 CPU 成本？

3. 转移所有权后，究竟消除了哪些工作？
   是否存在隐藏克隆、延迟析构或者成本转移？

4. 成功和错误响应能否保持逐字节一致？
   键序、ID、null、traceparent 和 voice 预算是否保持？

5. 哪些客户端入口和 RPC 经过目标路径？
   哪些入口绕过该路径？

6. P0 和 P1 下，端到端 p95、p99 分别变化多少？

7. 自然新旧批次构成、固定构成、同步和无写结果是否一致？

8. 降低的响应构造成本是否真正进入端到端读尾？

9. 调度、到达偏差、锁等待、映射和编码分别贡献多少？

10. 写入性能、CPU、RSS、小 RPC 和相邻路径是否出现回退？

11. 直接应用及持久化路径的构造、复用、版本推进和通知次数
    是否保持？

12. 授权、租约、失败回滚和完整批次是否保持？

13. 候选是否通过四项联合门槛？
    最终保留还是撤回？依据是什么？

14. 相对于节省的成本，引入的代码和维护复杂度是否值得？

15. 哪些结论仍不确定？
    哪些新证据会推翻本轮判断？

16. 下一轮最值得研究的方向是什么？

最终回复附

- 工作树路径
- 分支
- 起始和最终完整 SHA
- 测试结果
- 所有原始失败
- 已知限制
- 原始证据目录
- SHA-256 清单
- 复跑入口
- 设计、计划和报告链接

保留本地分支和工作树等待审阅。

## 九、后续方向的优先级

| 优先级 | 方向 | 当前证据 |
|---|---|---|
| 1 | Gateway 响应 Value 复用 | 第八轮优化诊断实服千行重建 42,009 次分配或重分配，端到端收益未知 |
| 2 | Search 持久化预检复用 | 千项全变实际构造 2,000 个实例 |
| 3 | 调度与到达偏差 | 计划发起偏差 p95 约 5 ms |
| 4 | 原子发布结构 | 尚未通过锁主导假设 |

仅允许在全部前置条件通过且另获批准后实施第一项。其他方向只记录证据，不实施。

后三项记录新证据，不顺带实施。

Search 持久化预检复用涉及

- 凭据漂移
- 策略变化
- 输入一致性
- 持久化状态变化
- 失败恢复
- 事务正确性

必须独立设计与审批。

只有在以下三种证据同时成立时，才重新考虑原子发布结构

1. 具有代表性的请求分布下，优化实服取得直接等锁证据。
2. 独立改变竞争窗口的实验验证锁等待具有因果主导作用。
3. 双条件、双尾逐请求扣除等待后共同证明等待占主导。

在此之前，不预设 ArcSwap、RCU、MVCC、分片锁、
后台线程或延迟回收值得引入。

如果 E 最终没有通过门槛，接受保留原版的结果。

不得为了交付生产优化而制造未经证实的收益。

## 十、必读资料

所有路径相对仓库根目录。

开工时完整阅读下列资料，并按照历史文档引用继续追踪
相关设计、计划、研究报告和验收约束。

历史分支、日期、路径和数据只供追溯。

实际执行以本轮指令和当前检出为准。

路径迁移时按 Git 历史和符号追踪。

### 第八轮及合并后新增资料，先读

- docs/superpowers/specs/2026-12-15-zahir-gateway-response-design.md
- docs/superpowers/plans/2026-12-15-zahir-gateway-response.md
- docs/superpowers/runs/2026-12-15-zahir-gateway-response.md
- docs/superpowers/runs/2026-12-14-capability-lease-identity.md
- docs/superpowers/runs/2026-12-13-mode-performance-and-size/README.md
- docs/reference/MCP_CAPABILITY.md
- scripts/zahir_gateway_response/（全读，含 check.sh、environment.py、mounts.py、records.py、live.py、matrix_replay.py、evidence.py、wire.py、diagnostic.py、replay.py、补丁和全部 test_*.py）
- src/bin/aleph-server/commands/start/mod.rs
- src/bin/aleph-server/commands/start/builder/agent_init/mod.rs
- src/bin/aleph-server/commands/start/builder/startup_resources.rs
- src/gateway/server/connection/local_ipc.rs
- src/gateway/server/connection/web_v1.rs
- src/gateway/middleware/chain.rs
- src/gateway/handlers/session/db_handlers/directory.rs
- shared/protocol/src/channels.rs
- shared/protocol/src/framing.rs
- shared/protocol/src/jsonrpc.rs
- qa/nsh_voice/lifecycle.py
- qa/zahir_provider_dual.py
- qa/test_zahir_provider_dual.py
- scripts/measure_lease_identity.py

### 第八轮封存证据与复跑

从主检出根目录定位 L 后，在完整的固定检出根运行下列命令。若已切入独立工作树，把 L 指向主检出下同一个绝对路径。第八轮使用 Python 3.14.2、websockets 16.0。回放需要完整仓库的 qa 依赖。清单根哈希先与下表核对，输出统一进新的私有目录。不要修改历史工作树路径、脚本或封存目录。

| 清单 | 条目 | SHA-256 |
|---|---:|---|
| L/A-INVESTIGATION.sha256 | 632 | 9519a70074321ed42c6ff2a34f8a4b4fc8bf268c3007b55a1e98d78f8e87845f |
| X/INPUTS.sha256 | 2 | 798e9352ceb64f3bf546501c7647e8974f9867825d86d85d1aa910bef4f6c2b2 |
| X/RUN.sha256 | 129 | 3a06b22285d174fdb93d8a5f53f49f8dfc6a6da1b1ac834faecb943ca0dd4370 |
| X/FINAL.sha256 | 2,707 | 8bb966ea26167876020997cc961f32e13a9b51e2704514f77beb627b14322766 |

~~~sh
set -eu
umask 077
L="$PWD/.worktrees/zahir-gateway-response-lab"
X="$L/execution-01"
NEW=$(mktemp -d)
shasum -a 256 "$L/A-INVESTIGATION.sha256" "$X/INPUTS.sha256" "$X/RUN.sha256" "$X/FINAL.sha256"
python3 -B "$X/seal-final.py" check
sh scripts/zahir_gateway_response/check.sh --root "$X" --out "$NEW/tables"
diff -qr "$X/tables" "$NEW/tables"
python3 -B "$X/ledger.py" "$NEW/ledger"
diff -qr "$X/ledger" "$NEW/ledger"
~~~

第八轮基准为 30 项测试、29 份回放结果及 277 条启动记录。索引包含负例和失败，不等于全绿。查阅 L/baseline/registration.md、clarifications.md、local.md、aaL-4-0-A、L/tools、L/history、X/delivery/FAILURES.md、X/review、X/ledger、X/tables/processes 下的 invalid.tsv、failed-clocks.tsv、partial-only.json、shapeLD.tsv，以及 X/qa/combined9 与 X/live。旧 mounts.py 是对封存构造的否决检查，不能签发第九轮准入。遇到历史源码指纹变化，在新私有目录从 91c10e23af977470e596e53ca5181dcf6ccef303 导出完整快照核验，当前源码另做验证。

### 1. 仓库与架构

- AGENTS.md
- docs/reference/SUBSYSTEM_ROUTING.md
- docs/reference/REDLINES.md
- docs/reference/ARCHITECTURE.md
- docs/reference/FEATURE_LOCATOR.md
- docs/reference/GATEWAY.md
- docs/reference/SECURITY.md
- docs/reference/SESSION_SERVICE.md

### 2. 第七轮，历史测量与正确性约束

- docs/superpowers/prompts/2026-12-14-zahir-staggered-reads.md
- docs/superpowers/specs/2026-12-14-zahir-staggered-reads-design.md
- docs/superpowers/plans/2026-12-14-zahir-staggered-reads.md
- docs/superpowers/runs/2026-12-14-zahir-staggered-reads.md

完整阅读第七轮任务提示所列的所有参考资料。

继承适用的约束、回归范围和验收矩阵。

特别阅读第七轮设计中关于 E 的独立审批、协议兼容性和
真实服务判据的内容。

第七轮批准的实施范围不自动延续至本轮。

### 3. 第六轮

- docs/superpowers/prompts/2026-12-13-zahir-provider-incremental.md
- docs/superpowers/specs/2026-12-14-zahir-provider-incremental-design.md
- docs/superpowers/plans/2026-12-14-zahir-provider-incremental.md
- docs/superpowers/runs/2026-12-13-zahir-provider-incremental.md

### 4. Provider 第三阶段

- docs/superpowers/prompts/2026-12-13-zahir-provider-pass3.md
- docs/superpowers/specs/2026-12-13-zahir-provider-pass3-design.md
- docs/superpowers/plans/2026-12-13-zahir-provider-pass3.md
- docs/superpowers/runs/2026-12-13-zahir-provider-pass3.md

### 5. 历轮研究

- docs/superpowers/runs/2026-12-12-zahir-discovery-performance.md
- docs/superpowers/runs/2026-12-12-zahir-wire-and-replacement.md
- docs/superpowers/runs/2026-12-12-zahir-discovery-lock-contention.md
- docs/superpowers/runs/2026-12-13-zahir-replacement-write-lock.md
- docs/superpowers/runs/2026-12-12-zahir-provider-granularity.md
- docs/superpowers/runs/2026-12-13-zahir-atomic-publication.md
- docs/superpowers/runs/2026-12-14-desktop-project-cwd.md

### 6. 本轮重点源码

- src/gateway/server/connection/mod.rs
- src/gateway/server/connection/rpc.rs
- src/gateway/server/connection/rpc/directory.rs
- src/gateway/server/connection/dispatch.rs
- src/gateway/protocol.rs
- src/gateway/trace_context.rs
- src/gateway/middleware/mod.rs
- src/gateway/handlers/voice_turn.rs
- src/gateway/handlers/capabilities.rs
- src/gateway/handlers/capabilities/resource_probe/discovery/mounted.rs
- src/gateway/channel_registry.rs
- src/gateway/channel_registry/publication.rs
- src/gateway/channel_registry/capability.rs

沿实际调用关系继续阅读相关中间件、授权、幂等、协议适配、
连接发送和语音响应预算代码。

核对 Cargo.toml、Cargo.lock 及 serde_json 的实际特性。

### 7. Capability、Search 与配置

- src/capability/provider_registry.rs
- src/capability/ownership.rs
- src/capability/owned_resource.rs
- src/capability/provider.rs
- src/capability/zahir_facade.rs
- src/capability/projection_host.rs
- src/search/handle.rs
- src/search/registry.rs
- src/search/factory.rs
- src/search/capability.rs
- src/config/patcher.rs
- src/config/live_apply.rs

### 8. 探针、测量与回放

- scripts/zahir_staggered/
- scripts/zahir_staggered/probe.py
- scripts/zahir_staggered/replay.py
- scripts/zahir_staggered/compare.py
- scripts/zahir_staggered/decision.py
- scripts/zahir_staggered/streams.py
- scripts/zahir_staggered/plain.patch
- scripts/zahir_staggered/diagnostic.patch
- scripts/provider_replay.py
- scripts/measure_provider_updates.py
- scripts/measure_resource_discovery.py
- scripts/measure_resource_discovery_pass3.py
- scripts/analyze_resource_contention.py
- scripts/resource_discovery_trace.patch
- scripts/resource_discovery_trace_pass3.patch
- scripts/resource_discovery_contention.rs
- scripts/capability_wiring_audit.py
- scripts/rpc_wiring_audit.py
- scripts/check_core_regressions.py

以及这些入口对应的 Python 自测和历史诊断补丁。

### 9. 真实 Gateway QA

- qa/channels/measure_provider_updates.py
- qa/channels/test_provider_updates.py
- qa/channels/measure_search_publication.py
- qa/channels/test_measure_search_publication.py
- qa/channels/measure_channel_discovery.py
- qa/channels/webhook_provider_lifecycle.py
- qa/channels/feishu_provider_lifecycle.py
- qa/gateway_authorization.py
- qa/gateway_network_live.py
- qa/gateway_network_bind.py
- qa/gateway_network_access.py
- qa/project_cwd/

### 10. 第七轮本机持久证据

只读目录

/Volumes/TBU/Workspace/Aleph/.worktrees/zahir-staggered-reads-lab/

重点阅读

- BASELINE.sha256
- candidates/CANDIDATES.sha256
- evidence/protocol.md
- evidence/supplement.md
- evidence/tables-2/
- candidates/evidence/
- fixed.rs
- grab.py
- integration8/

两份封存清单

BASELINE.sha256

be86d1fab73e6aeb74003a8e4d07e0725bbab11165b118397abb024d748ce850

共 1,798 个文件。

candidates/CANDIDATES.sha256

6ce9fc011fb43f5c958ce1c3419a0c023868042ac54314bd0675c3b2ce7666c6

共 1,492 个文件。

第七轮任务工作树和分支已经合并、清理。

原来的部分 verify.sh 脚本依赖此前的绝对工作树路径。

不要直接修改这些历史脚本或重新创建同名历史任务工作树。

优先使用当前 main 中已经合入的脚本和独立输出目录回放。

在第七轮只读证据根目录执行清单验证

~~~sh
python3 -B seal7.py check
python3 -B candidates/seal.py check
~~~

候选判定表可使用当前检出的

scripts/zahir_staggered/decision.py

配合第七轮封存的 candidates/evidence、
evidence/tables-2/pairs.tsv 和新的独立输出目录进行重算。

不得向封存目录写入新样本或覆盖历史数据。

如历史证据缺失，明确标注并重新实测。

## 十一、最终原则

始终从第一性原理出发。

优先消除已经被证据确认的重复工作。

优先选择能够保持现有架构、减少工作量、减少代码复杂度、
保持授权语义并能被独立验证的方案。

性能、正确性、复杂度和可维护性同时纳入取舍。

保持独立判断。

不要因为第七轮发现了 42,009 次分配调用，就预设 E 必然值得保留。

如果真实优化服务器的端到端收益不足以通过预定门槛，
就撤回生产候选，保留能够解释原因的证据。

本轮最重要的交付是得到一个可信、可复现、可以被反驳的结论，
并且在确实存在稳定收益时，将最小且正确的优化留在生产代码中。
