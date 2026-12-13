# #31 系统密钥与 GitHub 状态读回 / System key and GitHub status readback

2026-12-14 · macOS · `codex/shell-authority-next-readback` 从 `e3e9948a3b` 开始。 / Local macOS follow-up from `e3e9948a3b` on `codex/shell-authority-next-readback`.

## 桌面核对 / Desktop verification

`NativeTarget::account_proof` 负责现有登录的只读恢复，`PendingGitHubReadback::verify` 负责一次性放行后的确认。两者共用桌面校验，要求 `gh` 与独立服务读回报告相同的 scope 集合。既有登录若两方一致且都覆盖请求权限，可以用于恢复核对。放行后确认继续要求请求的精确 scope 集合。回归测试覆盖两方一致、顺序不同和两种方向的额外权限。 / `NativeTarget::account_proof` handles read-only recovery and `PendingGitHubReadback::verify` handles confirmation after one-use release. Both require equal scope sets from `gh` and the independent service observation. Recovery allows an existing grant when both sources agree and cover the request. Post-release confirmation requires the exact requested set. The regression covers agreement, ordering and extra scopes in either source.

签署宿主接入时需要按平台和用途完成 #41B，重验当前桌面与 Core 权限，并在私有通道内取得正式 `gh` 客户端的状态与同一配置的独立系统存储和服务读回。公开系统状态无法证明某项密钥可用、操作员已重新认证或凭据处于保护存储。此次只有本机隔离负对照，正式用途仍未启用。 / Integration requires #41B for the platform and purpose, a freshly verified desktop and current Core authority, then private status capture from the verified official `gh` client and an independent system-store and service observation for the same profile. Public OS status establishes only the queried OS state. This run exercised local isolated negative controls. Official purposes remain disabled. [接续计划 / Follow-up plan](../plans/2026-12-13-shell-authorization-handoff.md) · [前次收据 / Prior receipt](2026-12-14-shell-authority-live.md)

## 本机结果 / Local results

- Security.framework `SecKeychainGetStatus` 对私有临时目录内显式指定的不存在 Keychain 返回 `errSecNoSuchKeychain`（`-25294`）。两组 `gh` 调用前后各复查一次。探针未打开默认 Keychain 或查询条目。 / `SecKeychainGetStatus` returned `errSecNoSuchKeychain` (`-25294`) for the explicit absent Keychain in a private temporary directory before and after each pair of `gh` invocations. The probe used neither the default Keychain nor item queries.
- 本机安装的 `gh` 在 macOS 沙箱内分别用空环境和独立 `HOME`、`GH_CONFIG_DIR` 运行。每组分别启动文本与 JSON 进程。文本退出 1，JSON 退出 0 且 `hosts` 为空。沙箱禁用网络、Mach 查询、写入和真实家目录读取，两次公开 OS 查询独立于 `gh`。 / The installed `gh` ran in the macOS sandbox with an empty environment and with separate `HOME` and `GH_CONFIG_DIR`. Each configuration used distinct text and JSON processes. Text exited 1. JSON exited 0 with empty `hosts`. The sandbox denied network, Mach lookup, writes and reads of the real home directory. The OS status came independently from Security.framework.
- 桌面回归起初拒绝条件失败，加入权限集比较后 `shell_auth::` 通过 48 项，正式签署归档测试按原条件忽略 1 项。Python 登录测试通过 12 项。以测试产物运行只读 `--native` 探针退出 2，收据为 `unverifiable` 和 `target_not_supplied`。 / The new Desktop regression first failed on the wider CLI scope claim. After the equality check, `shell_auth::` passed 48 tests and skipped the existing signed-archive test. All 12 Python login tests passed. The `--native` probe against the Desktop test artifact exited 2 with `unverifiable` and `target_not_supplied`.
- 未执行登录、认证请求、实际密钥用途或账号变更。正式客户端来源、签署宿主、在线服务独立读回、系统存储的具体用途以及 Linux 和 Windows 实机本轮未验证。 / This run performed no login, authentication requests, credential use or account mutation. Verified client provenance, signed hosts, independent live service readback, purpose-specific system storage behavior and Linux and Windows remain unverified in this run.

```bash
run_dir=$(mktemp -d /private/tmp/aleph-shell31.XXXXXX)
CARGO_TARGET_DIR="$run_dir/target" CARGO_BUILD_JOBS=1 \
  cargo test --locked -p aleph-desktop --lib shell_auth::
python3 -B -m unittest discover -s qa/sandbox -p test_native_login.py
python3 -B qa/sandbox/native_login.py --self-test
```
