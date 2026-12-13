# Shell #41A 平台身份阶段收据 / Shell #41A platform identity stage receipt

## 交付 / Delivery

平台工作树基于 `91e22d2a7b`。`f543dff185` 增加可信归档成员、平台进程与交互身份校验及 macOS、Windows 受保护密钥客户端。`c03d09385b` 增加 Darwin 内核对端探针。`3db102e690` 增加 Linux 受保护本机服务客户端、半关闭检测、密钥重验及 Windows 本机管道和安装 ACL 加固。`4d3addad3f` 将内核探针扩展到 Linux。Core 继续拥有一次性挑战、绑定、代次和授权。私有传输所有者在关闭、换接、复用端点之前同步取消观察。

The platform branch starts at `91e22d2a7b`. `f543dff185` adds trusted archive membership, process and interactive identity checks, and the protected-key clients for macOS and Windows. `c03d09385b` adds the Darwin kernel probe. `3db102e690` adds the Linux protected local-service client, half-close detection, key rechecks, and Windows local-pipe and installation ACL checks. `4d3addad3f` extends the kernel probe to Linux. Core owns one-use challenges, bindings, generations and authorization. The private transport owner cancels observation before closing, handing over or reusing the endpoint.

`VerifiedRelease::verify` 固定使用 NSH 配置内置的发行更新公钥，验证原始清单签名、平台归档大小、摘要及角色成员。`VerifiedLocalPeer::verify` 在双方分别验活体进程、账户和当前桌面。两端使用反向角色及同一个 Core 连接 nonce。`revalidate` 在等待与效果边界上重新读取平台证据。Host 使用平台私钥签署规范登记挑战。Core 重新验证端点和签名。Linux 另向已认证服务读回 Core 侧看到的登记公钥。

`VerifiedRelease::verify` uses the updater key embedded in the NSH configuration to validate the signed manifest bytes, archive size and digest, and platform role membership. Both ends call `VerifiedLocalPeer::verify` with reversed roles and the same Core connection nonce to check the live process, account and desktop. `revalidate` rereads platform evidence at wait and effect boundaries. The host signs the canonical enrollment challenge through the platform key service. Core revalidates the endpoint and signature. On Linux, Core independently reads the enrollment public key from the authenticated service.

## 平台证据 / Platform evidence

| 平台 / Platform | 实现和实测 / Implementation and observations | 待正式验收 / Remaining signed acceptance |
|---|---|---|
| macOS arm64 | 双端用 Darwin audit token 定位 Security.framework 活体代码，核对 Developer ID 签名、Hardened Runtime、归档成员和 `/Applications` 安装保护。交互会话绑定控制台与审计会话，系统账户绑定目录 UUID。Secure Enclave 加密密钥使用本机用户在场授权。实机探针双向 PID/UID、audit session 和断连均通过。`/Applications/Aleph.app` 完整性通过并被识别为 ad hoc，资格拒绝，零提示。 / Darwin audit token selects live Security.framework code. Developer ID, hardened runtime, archive membership and protected `/Applications` installation checks are implemented. The account binds to its directory UUID and the foreground audit session. The key client requires Secure Enclave and user presence. The real probe saw both kernel peers, an audit session and disconnection. The installed bundle passed integrity, was identified as ad hoc and was ineligible with zero prompts. | 官方各角色签名及归档、正式 install 权限，真实锁屏及切换用户负对照，Keychain 访问控制读回、用户在场的签名、撤销、轮换与已认证主机接线。 / Official signatures and archive, protection of the installed layout, real lock and account-switch negatives, Keychain access-control readback, user-presence signing, invalidation, rotation and verified host wiring. |
| Debian 13 x86_64 | 双端用 Unix 对等凭据、内核 pidfd、初始 PID/用户命名空间及保护的 fs-verity 安装。logind 独立列举活动图形桌面，服务另证锁态与账户代次。真实探针双端 PID/UID、pidfd 的 `CLOEXEC` 与退出可读、断连均通过。候选桌面 0，system bus 服务无 owner，未发现 TPM resource manager。 / The client checks Unix peer credentials, kernel pidfd, initial PID and user namespaces and protected fs-verity installations. logind inventories active graphical desktops and the service must separately establish lock state and account incarnation. The native probe observed both peer PIDs and UIDs, a close-on-exec pidfd, process exit and disconnection. The host had zero candidate desktops, no system bus owner for the service and no TPM resource manager. | 官方归档内的服务、系统安装的固定 unit 与 D-Bus 策略、独立桌面锁态和账户代次权威、polkit 私有同意与受保护 TPM 后端、已授权的唯一解锁桌面。 / The official broker archive member, installed fixed unit and D-Bus policy, independent lock and account authority, private polkit consent, protected TPM backend and a single authorized unlocked desktop. |
| Windows x86_64 | 客户端核对预持有的进程对象、命名管道、本机客户端机器身份、Windows 账户 SID 和登录代次。核对唯一 WTS 活动会话、WinSta0/Default、Authenticode 与 `/Program Files` 中的受保护路径和进程 ACL。CNG 客户端要求硬件提供者、禁止导出和用户在场 UI 属性。macOS 上 GNU `cargo check --tests` 编译通过。 / The client checks pre-held process objects, named pipes, local client machine identity, account SID and logon incarnation. It checks unique active WTS, WinSta0/Default, Authenticode, protected Program Files paths and process ACLs. CNG requires a hardware provider, export policy and user-presence UI policy. The Windows GNU test target compiled on macOS. | 原生 MSVC 与真正签署的 Program Files 安装、受保护私有管道和启动器进程 DACL、Windows Platform Crypto Provider 的真实同意与失效测试。 / Native MSVC with an officially signed Program Files installation, protected local pipe and launcher process ACL, and real consent and invalidation on the Windows Platform Crypto Provider. |

三平台当前没有 #41B 正向收据。真实受控安装、密钥解锁和 GitHub 登录均待各用途的独立验收。

No platform has positive #41B evidence at this stage. Controlled installation, credential unlock and GitHub login remain subject to separate acceptance for each purpose.

## Linux 私有服务契约 / Linux private service contract

客户端固定使用系统总线 `ai.aleph.ShellIdentity1` 和对象 `/ai/aleph/ShellIdentity1`。它核对 root owner、PID 1 的 systemd 单元、`MainPID`、`ExecStart`、固定 `FragmentPath`、`InvocationID`、未覆盖的单元和当前 owner。发布归档须包含 `Aleph/aleph-shell-identity`，安装为保护且启用 fs-verity 的 `/opt/Aleph/aleph-shell-identity`。该 TPM 适配器还要求内核 TPM 2 resource manager 的设备号与 sysfs 一致。较早的签名归档可以解析，缺成员时 Linux 服务身份验证拒绝。未安装或未运行时仅解析现有 owner，无自动启动动作。

The client uses the fixed system bus name `ai.aleph.ShellIdentity1` and object `/ai/aleph/ShellIdentity1`. It checks root ownership, PID 1 systemd, `MainPID`, `ExecStart`, the fixed `FragmentPath`, `InvocationID`, unit overrides and the current owner. The release must contain `Aleph/aleph-shell-identity`, installed as a protected fs-verity file at `/opt/Aleph/aleph-shell-identity`. This TPM adapter also checks the TPM 2 resource manager device number against sysfs. Older signed archives remain readable and cannot establish Linux broker identity without that member. The client resolves the live owner and leaves service activation to the operating system installation.

四个调用都携带版本、实际连接的 Unix fd、logind 会话对象、双方角色及归档摘要。服务要用系统总线的发送者凭据及该 fd 独立核对活体端点、可信进程启动、账户与会话。`ObserveDesktop` 返回独立核验的解锁桌面及 32 字节账户、会话代次。`OpenEnrollmentKey` 返回 32 字节密钥代次和 65 字节 P-256 公钥，只有验证后的 Host 可请求生成。`SignEnrollment` 核对当前代次，解析并规范化登记挑战，在 polkit 私有复验后用不可迁移的受保护密钥签名。`InvalidateEnrollmentKey` 只消费匹配当前代次的撤销。客户端每次核对调用响应的服务实例和密钥代次，并验证返回签名。服务及相应安装、授权和密钥后端尚未交付。

All four calls carry a protocol version, the connected Unix fd, the logind session object, both roles and archive digest. The service must independently authenticate live endpoints, trusted process launch, account and session using system-bus sender credentials and the fd. `ObserveDesktop` returns independently verified unlocked desktop state and 32-byte account and session incarnations. `OpenEnrollmentKey` returns a 32-byte key generation and a 65-byte P-256 public key. Creation is limited to the verified host. `SignEnrollment` checks the current generation, parses and canonicalizes the enrollment challenge, and signs with the protected non-migratable key after private polkit reauthentication. `InvalidateEnrollmentKey` consumes only the current generation. The client checks the responding service instance and key generation and validates returned signatures. The broker service, its installation and authorization policy, and its key backend remain to be delivered.

## 复跑 / Replay

macOS 首轮测试先观察到缺少 `identity` 模块，再实现。最终 `shell_auth_identity -- --list` 命中 8 项，`shell_auth` 19 通过、0 失败，Python 原有 `test_native_identity.py` 7 项通过。Windows GNU 编译有两条已有 `swift_bridge` 警告。Linux 真机测试使用仅含 `desktop/shared`、`shared/protocol` 及 NSH 配置的隔离工作区、单编译任务和低优先级。先在隔离的 Shell 模块跑 18 项，再以完整 `aleph-desktop` 包对最终源码列出 8 项身份测试并通过全部 19 项 `shell_auth` 测试。

The macOS red run observed the missing `identity` module before implementation. The final list contained 8 identity tests. All 19 macOS `shell_auth` tests and 7 existing Python identity tests passed. Windows GNU emitted two existing `swift_bridge` warnings. Native Debian verification used a workspace containing only `desktop/shared`, `shared/protocol` and the NSH configuration, with one build job and low CPU priority. The isolated Shell module passed 18 tests first. The full `aleph-desktop` package then listed 8 identity tests and passed all 19 `shell_auth` tests against the final source.

```bash
CARGO_BUILD_JOBS=2 cargo test --locked -p aleph-desktop --lib shell_auth_identity -- --list
CARGO_BUILD_JOBS=2 cargo test --locked -p aleph-desktop --lib shell_auth
CARGO_BUILD_JOBS=2 cargo check --locked -p aleph-desktop --tests --target x86_64-pc-windows-gnu
python3 -B -m unittest discover -s qa/sandbox -p test_native_identity.py
python3 -B qa/sandbox/native_identity.py --live-peer-probe
CARGO_BUILD_JOBS=1 cargo test --locked -p aleph-desktop --lib shell_auth # native Debian
python3 -B qa/sandbox/native_identity.py /Applications/Aleph.app
```

签署验收先用官方归档、受保护安装及已授权的唯一解锁桌面启动两端，再使用各端对应角色复验。逐次保存拒绝、同意、取消、过期、断连、账户重建、撤销和轮换后的独立结果。内核探针证据仅覆盖内核连接行为。

For signed acceptance, start the endpoints from the official archive and protected installation in a single authorized unlocked desktop. Revalidate the corresponding roles at both ends. Record independent outcomes for refusal, consent, cancellation, expiry, disconnection, account recreation, invalidation and rotation. The kernel probe covers kernel connection behavior.
