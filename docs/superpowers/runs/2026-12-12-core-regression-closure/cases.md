# 原始 70 项定位 / Original 70 cases

编号使用[原名单](../2026-12-12-browser-provider-verification/core.json)中 `still_failed` 的顺序，从 1 开始。每一行指明判据和反例。[结果](results.json)保留完整名称、原断言位置及各次结果。单跑指同一个进程串行运行原 70 项。

IDs follow the one-based order of the previous failure list. See the results for names, original failure sites and outcomes. The focused run executes all 70 in one serial process. Each row identifies the invariant and its control.

| ID | 根因与验证 | Cause and check |
|---|---|---|
| 1–10 | 浏览器执行迁入 Provider，Core 扫描旧目录。两包复用 Provider 源码守卫，检查表单覆盖、引擎读路径、句柄构造、属性、构建点、实时读取标记、RawDom、DOM agent、角色表及序列化。保留旧名与识别器对照。 | Both packages now check Provider sources. Keep each name and detector controls for overrides, engine arms, handle origin, attribute access, builders, live flags, RawDom, DOM agents, roles and wire omissions. |
| 11 | 截图限额错误与后端错误混用。独立限额类型覆盖解码和编码错误，后端错误仍走统一格式化。 | Typed image-limit errors keep the backend formatter guard intact. |
| 12 | 引用外形检查随执行迁移。检查实际查表顺序，并在写入任何字段前验证整批引用，覆盖第二项已失效和 getter 变化。 | Check shape before lookup and preflight the entire fill batch. Exercise a stale later entry and changed getter. |
| 13 | 构建诊断工具要用 Tokio。异步执行原 Schema 操作体断言。 | Run schema assertions under Tokio, which tool construction needs. |
| 14 | 可写祖先导致真实安装校验提前拒绝。把真实 provider 与摘要复制到临时安装树，验证可写时拒绝，收紧权限后再测试损坏 PATH。 | Verify the real macOS provider in a temporary installation. Reject writable paths before exercising the broken PATH fixture. |
| 15 | Loop 注册状态污染目标键选择。在子进程安装真实策略并核对只写 loop 键。 | Exercise the real Loop selector in a fresh child and require the goal key to stay absent. |
| 16、32 | spend 策略槽在进程内持续生效。隔离写入者，分别重查浏览器被动应用和终端待重试修订。 | Isolate persistent spend writers. Repeat passive browser apply and pending terminal revision with the predecessor. |
| 17 | 旧文本匹配漏掉增量保存调用。按语法树读取正确参数，排除字符串和注释。 | Parse literal section arguments of save calls. Reject string and comment decoys. |
| 18、23、27 | 缺少内嵌资源。补齐两个 gitlink，保留路径、安装校验、命令冲突检查和空目录失败。 | Exact submodules restore config paths, plugin validation and command collision tests. Empty trees still fail. |
| 19 | 自述列出已删除的三个 fetch 键。更新 skills 子模块，保留从当前配置和启动键推导的检查。 | Correct three phantom fetch fields in the self skill and validate against the application and startup schema. |
| 20 | 64 个工具的 Schema 超过上限。精简桌面参数说明，保留字段与 104185 字节上限。 | Compress desktop field descriptions while preserving the schema ceiling and tool set. |
| 21 | 旧输入实际为相邻链接。真嵌套只输出一个链接，相邻保留两个。 | Distinguish a nested image from adjacent links by counting rendered anchors and checking URLs. |
| 22 | 提交授权时按显示名重查运行实例。用注册表的运行键核准，验证撤销和替换。 | Recheck the active runtime key at grant commit, including revocation and replacement. |
| 24 | 整个文件命中会漏掉同文件的另一条退役路径。分别检查处理函数，移除 reset 清理即失败。 | Require retirement per handler. Delete cleanup cannot hide a missing reset cleanup. |
| 25、41 | 分组导入和协议常量解析不全，网络变更无显式分类。解析真实生产者及别名，未知常量拒绝。仅空网络刷新可广播。 | Resolve grouped imports and protocol aliases, including run.subagent_tree. Reject unknowns. Explicitly classify payload-free network refresh. |
| 26 | 播种失败路径已变化。缺回执、归入侧会话或提前传播错误都必须失败。 | Pin main-session notification on seeding failure, including early-return and wrong-session controls. |
| 28 | 两个入口的写入与排队必须指向相同请求。改为克隆元数据或打到其他请求均失败。 | Match slash metadata on both queued requests. Reject cloned or unrelated metadata. |
| 29 | 可取消和普通分支各固定一次模型。分别核对调用次序和取消优先级。 | Require one model pin on each mutually exclusive path before admission. |
| 30、31 | 禁用通道先被拦截。分别验证禁用无连接、启用后无效策略拒绝和配置更新。 | Separate disabled cold start from invalid policy on enabled Signal and Telegram instances. |
| 33 | 团队目录变更缺少归属判据。按实时团队或删除前的归属判断，覆盖跨用户、项目、两种删除及内部字段剥离。 | Resolve team changes against current teams or captured deletion ownership. Test foreign callers, project scope, both delete paths and private-field removal. |
| 34–37 | 注册循环和绑定遮蔽导致 RPC 清单失真。解析真实接收者并核对角色、登记和裁定，未知注册拒绝。 | Track lexical bindings and actual registrations. Check roles and rulings, including unknown receivers and shadowing. |
| 38 | 缺指标时仍有待计费标记。断言 run_id 和 pending，拒绝伪造零值和重复计费。 | Assert the pending-cost marker, absent gauges and idempotent reconciliation. |
| 39 | refresh 可能启动能力，移出只读通道。验证管理员、幂等键、回放、禁用及被动状态读取。 | Route explicit refresh through mutation admission. Check admin access, keys, replay, disabled state and passive status. |
| 40 | 旧测试期待未绑定成功。检查绑定、可见与不可见记录。真实 CLI 覆盖显式 IPC、端点冲突、未连接、WebSocket 拒绝和丢回执。 | Require bound visibility. Exercise the CLI on real IPC and unbound WebSocket, conflict, unavailable endpoint and lost response. |
| 42 | 移除已停用环境身份读取的 Voice relay 项，保留双向清单。 | Remove a retired ambient-reader entry and retain both directions of the census. |
| 43 | Voice 默认地址与探测不一致。共享后端地址，按已保存服务和模态取址，验证临时密钥、空白、错误协议与跨主机风险。 | Align Voice defaults and saved endpoint selection. Test inline and saved credentials, blanks, bad schemes and host separation. |
| 44 | 旧用例把编辑端点传给模型参数。显式构建编辑端点，对照可推导地址与仅有模型。 | Exercise the edit endpoint builder. A model or derivable URL alone is insufficient. |
| 45–48 | 工厂与后端职责变化。Azure 缺地址及空白拒绝。核对配置名称、别名与模型默认值的归属。 | Check Azure region validation plus configured Voice names, aliases and adapter defaults. |
| 49、50 | stdio 不能提供远端登录。使用远端夹具，并移除最后一个远端，验证剩余 stdio 不再发布登录。 | Check invisible servers, remote shutdown and login withdrawal with a live stdio entry left behind. |
| 51 | 后台发现读到开发者主目录。隔离发现根目录并验证手动与定时准入。 | Isolate discovery home during shared manual and scheduled Dream admission. |
| 52 | 无效响应和非零退出也用了 100 ms 停滞时限。对握手使用控制时限，保留真实挂起和恢复。 | Distinguish control handshakes from the 100 ms stalled process and check recovery. |
| 53、55 | 上下文包装和结算代码迁移。验证调用实际受包装，检查两种结果结算前不得提前退出。 | Check wrappers enclose the Harness run and both outcomes settle before propagation. |
| 54 | 普通只读快照不足以授权回放。准备和执行时重查可调用租约，关闭后拒绝，普通读取保留。 | Recheck a callable lease at replay preparation and execution. Closing the writer preserves ordinary reads only. |
| 56 | 文件系统可能在创建时拒绝无效名称。内存验证无损编码，再检查真实路径拒绝与别名。 | Exercise invalid native encoding in memory and verify rejection on the host filesystem. |
| 57 | 版本字面量的归属已迁移。钉住 obscura_tag 宏单一作者，检查其他位置无复制。 | Check the actual tag author and reject extra spellings. |
| 58、59 | 授权动词与事件读取者变更。对照 skills.update 与 observation 的真实调用点，维持双向核对。 | Reconcile authority verbs and event readers against live skills.update and observation sites. |
| 60 | 重导出被当作 YAML 解析器。用语法树区分真实读取和重导出。 | Distinguish YAML calls from re-exports with syntax-based controls. |
| 61、64–66、68、69 | 全局插件管理器影响后续发现。隔离发布者，重跑按所有者数据、同意、脚本内容、间接路径、项目可见性和顺序。 | Isolate manager installation. Repeat owner data, consent, script binding, indirect paths, project filtering and search order. |
| 62 | 旧计数漏掉 CodeMode。核对 26 项集合、重复项和 35000 ms 预算。 | Verify all 26 names, duplicates and the CodeMode budget. |
| 63 | 直接调用不能代替受理后的安全回放。验证直接拒绝、真实 SQLite 认领和关闭状态保持。 | Check direct denial, a sealed SQLite replay claim and passive status without startup. |
| 67 | 插件清理位置迁移。按函数核对删除与两份附属状态清理，缺失要失败。 | Pair removal with usage and activation cleanup per function. |
| 70 | 测试标记、注释或字面量误导临时目录检查。保留非空调用断言与吞掉守卫的反例。 | Keep a nonempty scratch census. Distinguish tests and decoys from helpers dropping the guard. |
