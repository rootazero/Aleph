# Shell 本机操作员绑定 / Local Shell Operator Implementation Plan

2026-12-15 · [本机临时授权实测 / Local consent evidence](../runs/2026-12-15-shell-local-auth.md) · macOS 已验证一把临时硬件密钥的登记、一次放行、签名、验签和撤销。Debian 已验证隔离安装与取消，真实 Xfce 无提示检查通过。配对 Gateway 的普通执行审批已核对允许和拒绝。本机授权交接、正式安装和 GitHub 网页授权仍需独立验收。 / macOS passed one ephemeral key enrollment, release, signature, verification and retirement. Debian passed isolated installation and cancellation checks. Live Xfce preflight passed without prompting. Paired Gateway execution approval passed allow and deny checks. Native handoff, production installation and GitHub web authorization remain open.

2026-12-15 · [本机接线验证 / Local wiring verification](../runs/2026-12-14-shell-trusted-operator.md) · Unix 自有启动现复用受保护配对凭据和 Core 的显式选项。受信 macOS 安装可在无目录时查看和撤销既有绑定。仍缺正式签发者、系统执行器与签署实测。三平台九格保持隐藏。 / Owned Unix launches now reuse protected pairing and explicit Core choices. A trusted macOS owner can inspect or revoke existing bindings without a catalog. The production issuer, executors and signed acceptance are outstanding. All nine combinations stay hidden.

2026-12-14 · [续办验证 / Follow-up verification](../runs/2026-12-14-shell-authority-followup.md) · macOS 和 Linux 自有子进程启动已接入双向核验。仍需 Core 选定登记范围、本机受保护的设备身份以及真实系统授权服务。 / Owned child startup on macOS and Linux now invokes reciprocal verification. A Core-selected enrollment scope, protected local device identity and native authorization services remain outstanding.

2026-12-14 · [首轮记录 / Initial run](../runs/2026-12-14-shell-authority-live.md) · 已接入账户修订、一次性签名操作、双向对端核验接口、专用连接和原生菜单。默认启动器没有签发入口。三平台官方签署正向与生产执行器仍未验收。 / Account revisions, one-use signed actions, bilateral verification APIs, private links and native menus are implemented. The default launcher supplies no issuer. Signed positive runs and production executors remain open on all platforms.

2026-12-13 · [验收记录 / Verification](../runs/2026-12-13-shell-local-operator.md) · 存储、挑战与授权复核已用测试宿主验证。登记与撤销入口、官方签署安装对端、操作系统认证和执行器尚未接通。 / Tests cover the store, challenges and consent checks. Native enrollment, release peer authentication, OS reauthentication and executors remain unavailable.

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 让本机用户显式登记和撤销自己可以接手的请求，并在原生授权前后核对。 / Let a local user enroll and revoke their own handoff scope and revalidate it around native consent.

**Architecture:** Rust Core 保存挑战、绑定和代次。可信桌面通过本机验证通道提供用户和安装证明。 / Core owns challenges and binding generations. The trusted desktop attests installation and user identity on a local channel. Continue the original Shell plan at Tasks 6–9.

**Tech Stack:** Rust, Tokio, rusqlite, existing NSH desktop packages, platform identity services.

**Spec:** [显式绑定补充 / Enrollment amendment](../specs/2026-12-13-shell-local-operator-design.md) · [原设计 / Shell design](../specs/2026-12-12-shell-native-auth-design.md) · [原计划 / Original plan](2026-12-12-shell-native-auth.md)

## Global Constraints

- 仅在 `.worktrees/shell-native-auth` 或独立子 worktree 工作。保留三层权限及硬拒绝。 / Work in isolated worktrees. Preserve all three policy layers and hard denials.
- 只准本机已复验的 Core 操作员登记本人。挑战只用一次，60 秒到期。 / Reauthenticated local Core operators enroll themselves only. Single use, 60-second expiry.
- 同机器、请求人及用途仅一个有效绑定。正式信任锚沿用 `desktop/nsh-shell/nsh.json` 的更新公钥。 / One active binding per machine, requester and concrete purpose. Pin the official update key.
- 秘密不进 Panel、工具、历史或日志。无可靠证明时不发布。 / No secret enters Panel, tools, logs or history. Hide unsupported capabilities.

## Review Focus

1. 到期边界与并发重放。 / Deny at exactly 60 seconds and consume once across simultaneous responses.
2. 重装、克隆与同名系统账号重建。 / Reinstallation, cloned data and recreated OS accounts require new proof.
3. 篡改宿主或以开发签名冒充正式安装。 / Reject a substituted peer or development publisher.
4. 多桌面与角色降级。 / No delivery to ambiguous sessions or demoted operators.
5. 撤销与外部提交或结果发布并发。 / Order revocation against both release and publication.

---

### Task 1: Core 绑定记录 / Core records

**Files:** Create `src/gateway/security/store/shell_operators.rs`. Modify `src/gateway/security/store/mod.rs`. Test in `src/gateway/security/store/tests.rs`.

**Interfaces:** `BindingKey { installation: [u8; 32], requester: String, purpose: Purpose }`, `Purpose::{Install, Unlock(String), Login { host: String, account: String, scopes: Vec<String> }}`. `Binding` adds operator ID, stable OS account incarnation, timestamp and generation. `SecurityStore::enroll_operator(&self, proof: VerifiedEnrollment) -> Result<Binding, BindingError>`, `revoke_operator(&self, key: &BindingKey, generation: u64, actor: &str) -> Result<(), BindingError>`. Declare the opaque `VerifiedEnrollment` proof in Task 1, with no deserializer. Accept construction only from the Task 2 verifier. Use mapped Core IDs, canonical target catalog entries and stable purpose identifiers for uniqueness. Check live roles in the transaction.

- [x] 先测重复登记、撤销与重开。 / Write `shell_operator_unique_after_restart` with `assert_eq!(second, Err(BindingError::Occupied))` and `assert!(reenrolled.generation > first.generation)`. Assert a member cannot enroll or revoke another operator.
- [ ] Run `cargo test --locked -p alephcore --lib shell_operator_unique` and observe missing APIs.
- [x] 在现有存储建表，唯一约束覆盖有效记录，保留撤销代次。 / Add transactional records, unique active scope and revocation history. Confine synthetic proof construction to tests.
- [x] Repeat the filter and require all cases passing on file and memory stores.
- [x] Commit `feat(shell): persist revocable local operator bindings` by the listed paths.

### Task 2: 本机信任与一次性挑战 / Local trust and challenges

**Files:** Create `src/gateway/desktop_capability/shell_auth/enrollment.rs` and `desktop/shared/src/shell_auth/enrollment.rs`. Modify their parent `shell_auth.rs` files and `desktop/shared/src/computer_use_ipc.rs`. Test alongside the two modules.

**Interfaces:** `PendingEnrollment::issue(key: BindingKey, peer: VerifiedPeer, now: Instant) -> Self` and `consume(self, response: HostProof, now: Instant) -> Result<VerifiedEnrollment, BindingError>`. Scope a random 32-byte challenge to both principals, target, connection, OS session, installation and provider generation. Keep pending state on the live call. Define `EnrollmentChallenge` as the public nonce and bound fields and `HostProof` as its authenticated response in the shared module. `VerifiedPeer` requires both official release evidence and OS peer checks from Task 3.

- [x] Write `shell_operator_challenge` tests with `assert!(consume_at(60).is_err())`, `assert_eq!(simultaneous_successes, 1)` and negative altered-field, host-loss and replay cases.
- [ ] Run `cargo test --locked -p alephcore --lib shell_operator_challenge` and confirm missing challenge behavior.
- [x] 原子取走挑战后验签，再将消费凭据交给 Task 1。 / Remove challenges before verification, invalidate on cancellation and authenticate the canonical signed fields. Use a monotonic clock. Keep ordinary RPC unable to manufacture a proof.
- [x] Repeat the Core filter and run `cargo test --locked -p aleph-desktop --lib shell_auth`. Require zero successful forged or late enrollments.
- [x] Commit `feat(shell): authenticate one-use desktop enrollment responses`.

### Task 3: 本机登记和撤销 / Native enrollment and revocation

**Files:** Create `shell_operator.rs` under each of `desktop/macos/src/`, `desktop/linux/src/` and `desktop/windows/src/` and declare in each `lib.rs`. Modify `desktop/nsh-shell/src/app.rs` and `desktop/shared/src/platform.rs`. Test native entry points alongside each host.

**Interfaces:** `async fn attest(&self, challenge: EnrollmentChallenge) -> Result<HostProof, NativeStatus>` on `LocalOperatorHost`, plus native-only list and revoke actions. Verify the installed app archive against the signed release manifest. Match actual peer identity and protected machine key possession before local account reauthentication. Use macOS code identity and LocalAuthentication, Linux protected service credentials with logind and polkit, Windows publisher identity and interactive logon verification. Record only opaque identities. Reject absent machine-bound key storage.

- [ ] Write `shell_operator_native_identity` with `assert_eq!(prompt_count, 0)` for invalid installation, copied keys, stale account or multiple sessions. Refusal and screen lock during enrollment leave no record.
- [ ] On each OS run `cargo test --locked -p aleph-desktop-OS shell_operator_native_identity` replacing OS with `macos`, `linux` or `windows`. Confirm missing host support.
- [ ] 桌面原生菜单启动，显示确切主体与用途。 / Add a native menu for local selection, list and revoke. Verify both endpoints. Obtain OS reauthentication under capture isolation and return only the bound proof. Keep development test issuers out of production builds.
- [ ] Repeat the platform filter and `cargo test --locked -p aleph-nsh-shell`. Record actual signed and unsigned results separately. Verify target substitution and writable installations fail before prompts. Check explicit local revocation and admin disable across restarts.
- [ ] Commit `feat(desktop): enroll and revoke verified local operators`.

### Task 4: 效果与结果复核 / Release and publication

**Files:** Modify `src/gateway/desktop_capability/shell_auth.rs`, `src/gateway/execution_engine/shell_authority.rs`, `src/gateway/execution_engine/shell_native.rs`, `src/bin/aleph-server/commands/start/mod.rs` and `src/gateway/security/store/shell_operators.rs`. Test in `src/gateway/desktop_capability/shell_auth/tests.rs`.

**Interfaces:** `try_with_binding<T>(&self, binding: &Binding, effect: impl FnOnce() -> T) -> Result<T, BindingError>` on the current security transaction. Recheck the pinned host key and active account identities against that generation. Reuse the held account connection to avoid re-locking SQLite. Feed only confirmed purposes into `ShellAuthCapability::targets`. Hold live session, original requester and current binding guards during each synchronous effect. Preserve existing device and provider retirement guards.

- [ ] Write `shell_operator_revoke_before_release` with `assert_eq!(releases, 0)` and `shell_operator_revoke_before_publication` with `assert_eq!(status, NativeStatus::Unknown)`. Include role downgrade, different requester, no binding, host loss and stale generation.
- [ ] Run `cargo test --locked -p alephcore --lib shell_operator_ shell_auth::` and confirm absent enforcement.
- [ ] 接入当前能力代次，分别在授权消费和发布时复核。 / Connect the authenticated adapter on demand. Verify at release and again before publishing. Require a fresh challenge after host restart. Keep unavailable executors hidden.
- [ ] Repeat the filters and the original plan's Tasks 6–9 probes on all three platforms. Check no prompt after denial, no secret in audit or traces, and independent postcondition success per operation. Record missing native evidence as incomplete.
- [x] Update `docs/reference/SECURITY.md` and `docs/reference/FEATURE_LOCATOR.md` to match enabled routes. Commit `feat(shell): enforce local enrollment at release and verification`.
