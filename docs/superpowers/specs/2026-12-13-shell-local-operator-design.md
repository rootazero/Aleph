# Shell 本机操作员显式绑定 / Explicit local operator binding for Shell

本补充只扩展[原设计](2026-12-12-shell-native-auth-design.md)最后一节对信任来源的限制。用户选择由本机已认证用户在可信桌面上显式绑定机器、系统账户和 Aleph 主体，并可撤销。签名、平台验证和原请求权限独立生效。本设计已批准。已验证范围和缺项见[验收记录](../runs/2026-12-13-shell-local-operator.md)。

This amendment changes the trust-source restriction in the [original design](2026-12-12-shell-native-auth-design.md) only. The user chose revocable enrollment by an authenticated local user on a trusted desktop. Signing, platform checks and requester permissions remain independent. The design is approved. See the [verification record](../runs/2026-12-13-shell-local-operator.md) for tested scope and remaining gaps.

## 范围和取舍 / Scope and approaches

| 方案 / Approach | 取舍 / Trade-off |
|---|---|
| 本机显式绑定，已选择 / Local enrollment, selected | 机器持有人可明确选择接手人并撤销。需要系统身份验证和可信的宿主通道。 / The machine operator can enroll and revoke locally. This requires OS identity verification and an authenticated host path. |
| 只用已有配对 / Existing pairing only | 已有设备身份只证明 Aleph 请求人。无法证明接手的本机账户，原生动作保持隐藏。 / Device pairing proves the requester alone. Native operations would stay hidden. |
| 组织托管 / Managed enrollment | 适合集中签发和回收，需要新的管理服务与组织信任根。本轮排除。 / Central issuance and revocation require a management service and an organizational root of trust. Out of scope. |

## 操作和权责 / Operation and authority

1. 用户在执行机器的桌面应用里打开本机授权，看到本机、当前系统账户、当前登录的本地 Aleph 操作员主体。Core 从现有身份库提供可选择的请求人。默认不选任何人。每次只为一个明确请求人选择允许接手的用途，安装、指定凭据用途、指定网页登录账户分别选择。远端网页、消息、普通 RPC 和模型均不能建立绑定。远程发起人可以与操作员不同。 / On the execution desktop, display the verified machine, OS account and current local Aleph operator. Choose one existing Core requester, with no default. Explicitly select installation, a credential purpose or a browser account. A remote page, message, ordinary RPC or model cannot enroll. Requester and operator can differ.
2. 本机可信宿主用系统界面再次验证当前交互用户，并显示实际绑定摘要。拒绝、超时、切换用户、无交互桌面、来源无法证明均不写入。Panel 只能请求打开本机界面，不能提交成功标记、系统账户、主机证明或授权结果。 / A trusted host shows the exact binding and verifies the active interactive user again through the OS. Refusal, timeout, user switch, headless operation or missing proof leave no record. Panel may open the native UI. It cannot assert identity or success.
3. Rust Core 在现有安全存储管理绑定和代次。绑定包含受保护的宿主安装公钥指纹、系统账户稳定标识、Aleph 操作员与请求人 ID、用途、创建时间和撤销状态。展示名不参与识别。私钥由本机受保护密钥服务持有，禁止明文降级。安装密钥更换、主体停用或撤销均使旧许可失效。重启后重新证明宿主和当前会话。 / Rust Core owns records and generations in its security store. Bind the installation key fingerprint, stable OS account, operator and requester IDs, purpose, creation time and revocation state. Use protected, machine-bound key storage without plaintext fallback. Key replacement, account deactivation and revocation invalidate grants. Reauthenticate the host and session after restart.
4. 用户可在同一台机器查看并撤销本人绑定，Core 账户管理方可单向禁用。撤销提交后撤回未消费请求，旧会话、旧证明及重新绑定前的许可失效。已交给系统的事务若无法撤回，报告可能已有外部结果，核实前不重试。撤销绑定不删除用户的外部账户。 / Operators can list and revoke their own bindings locally. Core account administrators can disable them. Invalidate pending releases and prior proofs on revocation. Report possible external effects after release, avoid automatic retry and leave unrelated credentials intact.

## 接线和安全条件 / Integration and safety

- 复用桌面 Bridge 和当前代次的 Computer Use Capability。可信本机入口独立于通用 Panel 消息，双向核验进程身份和受信安装来源。首次注册须先以系统认可的安装身份和交互账户核验本机端点，再接受新公钥。仅有回环地址、UID、设备令牌或自签公钥均不足。Core 签发一次性随机挑战，绑定用途、目标、请求人、操作员、连接、会话、宿主及代次，60 秒到期，使用后销毁。 / Reuse the desktop bridge and current Computer Use capability generation. Authenticate both local peers and their installations independently of general Panel messages before accepting an enrollment key. Loopback, UID, device tokens and self-asserted keys alone are insufficient. Core binds a single-use 60-second nonce to purpose, target, principals, connection, session, host and generation.
- 由宿主适配 macOS 的签名校验及本机认证、Linux 受信安装的桌面服务与 logind/polkit、Windows 受信发布者及交互登录会话。系统账户标识须覆盖账户重建。缺失可验证来源的平台隐藏相关动作。仅在用户操作时初始化，撤销或宿主退出后释放。 / Platform hosts verify signed macOS identities and local authentication, trusted Linux desktop services with logind and polkit, or Windows publisher and interactive logon identity. Detect OS account recreation. Hide unavailable operations. Start on demand and release on retirement.
- 在现有 `ShellAuthCapability` 上投影经绑定的目标。全局、Agent、Channel 三层策略和 Shell 硬拒绝先行，继续要求逐次批准和系统原生同意。授权消费与结果发布分别在活体权限、绑定代次及操作员会话保护下提交。关联数据不足时保持不可用，禁止推定默认操作员。 / Project eligible targets through `ShellAuthCapability`. Global, Agent, Channel and Shell hard denials precede any prompt. Each effect still requires separate approval and native consent. Recheck live authority, binding generation and operator session at release and publication. Never infer an operator.
- 密码、私钥、令牌和设备码只在可信本机交互，屏幕采集和自动化保持隔离。沿用原设计对签名安装事务、凭据用途和浏览器登录独立读回的约束。绑定本身不安装、不解锁、不登录。 / Confine secrets and device codes to private local interaction. Isolate capture and automation. Preserve the original independent checks for package transactions, credential purposes and browser login. Enrollment has no external effect.

## 实施边界 / Implementation boundaries

- 登记人须同时通过本机交互身份复验并持有当前 Core 的已认证操作员权限，限登记本人。无额外的机器管理员预批。安装须由原绑定操作员接手。系统如另需管理员认证，只能由系统原生界面处理，不得改变原操作员或批准范围。 / Self-enrollment requires a fresh local OS check and an authenticated Core operator. No prior machine administrator approval is required for enrollment. Keep the bound operator in charge even when the OS separately requires administrator authentication.
- 沿用[发行流程](../../reference/RELEASE.md)内置应用公钥及签名清单，对照已验证归档中的 Core、宿主及助手身份，并核对系统平台安装证明。仅接受官方签名发行链，密钥轮换随受信更新交付。开发构建仅可在隔离夹具内模拟，禁止在正式环境注册。 / Pin the existing application update key and authenticated release manifest. Verify Core, host and helper against the official archive and platform installation proofs. Roll trust through authenticated updates. Development identities are confined to isolated tests.
- 目标必须来自 Core 已登记的凭据用途或受信宿主的受限目录。首次 GitHub 登录由操作员在本机固定 github.com 及预期账号，权限集合来自该用途的受信定义。禁止从模型输入扩大范围。账户和范围均经独立核对后才恢复。 / Only existing Core credential purposes or bounded host catalog entries qualify. The local operator names the expected GitHub account on github.com before first login. The trusted purpose fixes required scopes. Verify both after login.
- 每台机器、请求人和具体用途至多一个有效绑定，重复登记须先明确撤销。会话歧义不广播，须恢复为唯一可信会话再重新授权。三平台三类用途均按原设计验收，未能实测的组合保持隐藏并列为缺项。 / Allow one active binding per installation, requester and concrete purpose. Require revocation before replacement. Never broadcast to ambiguous sessions. Require fresh consent once unambiguous. All three operations on all three platforms retain their original acceptance criteria. Hidden, unverified combinations remain open.

## 验收 / Acceptance

覆盖跨主体成功、未选用途、无绑定、伪造宿主、旧挑战重放、账号重建、机器克隆、会话切换、多桌面歧义、撤销与释放竞争、撤销与结果发布竞争、冷启动和宿主失联。审批拒绝、权限收紧和宿主缺失时，系统弹窗和外部效果均为零。每个平台单独报告真实认证、模拟测试和未验证项。审计记录主体、动作、主机、代次与结果，扫描记录、日志、模型上下文和错误文本确认不含秘密。平台 API、内部类型、存储迁移与测试夹具由实施者选定。

Test separate principals, purpose mismatch, missing binding, fake host, replay, account recreation, cloned machine, switched or ambiguous sessions, revocation racing release or publication, restart and host loss. Require zero OS prompts and effects on policy denial, approval refusal or unavailable host. Distinguish native evidence, fixtures and missing coverage per platform. Audit principals, operation, host, generation and outcome. Scan histories, logs, model context and errors for secrets. Builders choose APIs, internal types, migrations and fixtures.
