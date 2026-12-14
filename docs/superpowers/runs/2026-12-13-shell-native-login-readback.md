# #31 原生登录与密钥服务读回 / Native login and key-store readback

本轮在 `91e22d2a7b` 起点的 `codex/shell-authority-live-proof` 中实现只读 QA 探针。macOS、Debian 和 Windows 的原生 GitHub 登录和指定用途密钥服务终验均为 `unverifiable`。现有检出缺可信执行器和脱敏结果导出。`matching_unverified_claims` 仅表示提交的声明内部匹配预期账号、权限与平台存储类型。它不能证明服务端授权或密钥已安全保存。

This run adds a read-only QA probe on `codex/shell-authority-live-proof`, based on `91e22d2a7b`. Native GitHub login and purpose-bound key use remain `unverifiable` on macOS, Debian and Windows. This checkout lacks a trusted executor and redacted result export. `matching_unverified_claims` means the supplied claim matches the account, required scopes and platform store type. It does not prove a server grant or a protected write.

## 探针输入与隐私 / Probe input and privacy

`--native --binary PATH --out DIR` 读取候选文件的可执行格式与 SHA-256。给出 `--account` 和至少一个 `--require-scope` 后，可用 `--evidence-stdin` 显式提供不超过 4096 字节的脱敏 JSON。仅从非交互输入读取。原始 `gh` 输出、登录文件和凭据不可作为输入。二进制不启动，探针不运行 `gh`，不查询个人配置、系统凭据库或远端服务。收据只写固定状态、平台、二进制格式与摘要、未执行标记和缺失证据类别。

`--native --binary PATH --out DIR` identifies the candidate file format and SHA-256 without launching it. With `--account` and at least one `--require-scope`, `--evidence-stdin` accepts up to 4096 bytes of redacted JSON over non-interactive input. Supply neither raw `gh` output nor login files or credentials. The native probe launches no `gh` process and queries no personal configuration, system credential vault or remote service. The receipt records fixed statuses, platform, binary format and digest, whether it ran and the missing evidence categories.

允许的顶层字段是整数 `status_exit_code` 和对象 `hosts`。空对象记录为 `empty_hosts`。非空对象只允许一个 `github.com` 主机，且值须是单个账号对象。以下是合成夹具。`expires_at` 为 UTC 时间或 `null`，后者表示输入方未声明有限到期时间。符合该平台的 `secure_store` 值分别为 `macos_keychain`、`linux_secret_service` 和 `windows_credential_manager`。`secure_store` 只是声明。`service_scopes` 逐项核对必需权限，`token_source` 须为 `keyring`，`plaintext_fallback` 须为 `false`。未知或重复字段导致拒绝。

The top-level fields are integer `status_exit_code` and an object `hosts`. An empty object yields `empty_hosts`. A nonempty object allows exactly `github.com` with one account object. The following fixture is synthetic. `expires_at` contains a UTC timestamp or `null` for no finite expiry claimed. Use `macos_keychain`, `linux_secret_service` or `windows_credential_manager` for the corresponding `secure_store` claim. Required scopes must appear individually in `service_scopes`. The `token_source` must be `keyring` and `plaintext_fallback` must be `false`. Unknown or duplicate fields are rejected.

```json
{
  "status_exit_code": 0,
  "hosts": {
    "github.com": {
      "account": "fixture-operator",
      "active": true,
      "state": "success",
      "expires_at": null,
      "service_scopes": ["read:org"],
      "token_source": "keyring",
      "secure_store": "macos_keychain",
      "plaintext_fallback": false
    }
  }
}
```

## 实测与复跑 / Results and replay

macOS arm64 执行了两种隔离的 `--self-test` 环境，两次均实测 `gh auth status` 文本模式退出 `1`，JSON 模式退出 `0` 且 `hosts` 为空。`--native` 实际启动了十组只读探针对照，候选为 `/bin/ls`。缺证据、空主机、错主机、失败退出、匹配声明、错账号、缺权限、过期、明文回退和附加敏感字段的状态均符合预期，每组退出 `2` 并保留 `acceptance: unverifiable`。收据和标准输出一致，均无夹具中账号、权限、路径或敏感标记。三平台存储声明均有本机替身覆盖。新增回归先失败（11 项，30 个子用例错误），实现后 12 项登录测试通过，完整 `qa/sandbox` 结果为 69 通过、2 跳过。

The arm64 macOS `--self-test` used both isolation environments. Installed `gh auth status` returned text exit `1` and JSON exit `0` with empty `hosts` in each. Ten native-mode CLI controls identified `/bin/ls` and exercised missing evidence, empty hosts, wrong host, failed status, matching claims, wrong account, missing scopes, expiry, plaintext fallback and an unexpected sensitive field. Each produced the expected observation, exited `2` and retained `acceptance: unverifiable`. The receipt and standard output matched and did not include the fixture account, scope, path or canary. Local mocked tests exercised the storage claim for all three platforms. The new regressions first failed (11 tests, 30 subcase errors). After implementation, all 12 login tests passed. The full sandbox QA suite passed 69 tests with two skipped.

```bash
python3 -B -m unittest discover -s qa/sandbox -p 'test_native_login.py'
python3 -B qa/sandbox/native_login.py --self-test
printf '%s\n' '{"status_exit_code":0,"hosts":{}}' |
  python3 -B qa/sandbox/native_login.py --native --binary /bin/ls \
    --account fixture-operator --require-scope read:org --evidence-stdin \
    --out /tmp/aleph-login-qa-new
```

`--out` 必须是新目录，收据名为 `native-login.json`。有收据但无法终验时退出 `2`，写入失败退出 `1`。Debian 与 Windows 本轮没有原生运行。终验需要各平台的正式签署发行、双向活体对端、唯一解锁交互会话、登记和受保护密钥。登录还需要受信宿主在官方 `github.com` 页面完成限定用途的授权，独立核对服务端身份与权限，并证明系统存储写入成功且没有明文回退。指定用途的解锁另需系统证实本次重新认证及对应密钥能力。各自复跑拒绝、取消、撤销、恢复与不重复提交。本轮未打开登录页、运行登录命令、访问真实凭据或改写个人配置。

Use a new `--out` directory. The probe writes `native-login.json` and exits `2` for an unverifiable receipt or `1` on a write failure. Native Debian and Windows runs are pending. Final acceptance requires an official signed release, mutually verified live peers, a unique unlocked interactive session, enrollment and protected keys. Login additionally needs an official `github.com` flow in a trusted host, independent service identity and scope checks, and proof of a protected write without plaintext fallback. Purpose-bound unlock requires OS evidence of fresh reauthentication and that key capability. Verify refusal, cancellation, revocation, recovery and no duplicate effects per operation. This run opened no login page, performed no login, accessed no real credentials and changed no personal configuration.

[批准计划 / Approved plan](../plans/2026-12-12-shell-native-auth.md#task-8-密钥与-github-登录--key-use-and-github-login) · [交接 / Handoff](../plans/2026-12-13-shell-authorization-handoff.md) · [探针 / Probe](../../../qa/sandbox/native_login.py)
