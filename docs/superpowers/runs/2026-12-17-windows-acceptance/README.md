# Windows 安装权限对照 / Windows installation permissions

本机 Windows x64 复用[三份固定程序](../2026-12-16-mode-recovery/candidate/windows-control.json)，保持生产信任检查、原断言和超时不变。以下均为首次运行结果。[逐项记录](focus.json)按 `names` 的零基下标对应 `sha256`。每组列出失败下标、断言位置和进程退出码，同一进程的成功用例不计入失败。每组 25 个名称逐一解析，拒绝遗漏、重复、忽略和空输出。

Local Windows x64 used the three pinned executables above with unchanged trust policy, assertions and deadlines. The receipt indexes names and binary hashes from zero. Each schedule lists failed indices, assertion locations and process exits. A failing group does not make its passing members failures. Each schedule checks all 25 names and rejects omissions, duplicates, ignores and empty output.

|环境 / Environment|单项 / Individual|串行 / Serial|四线程 / Four threads|
|---|---:|---:|---:|
|f1 仓库内，指定 Python 与 Git cat / In checkout with explicit tools|2/25|2/25|2/25|
|f2 仅替换叶目录权限 / Change leaf permissions only|2/25|2/25|2/25|
|f3 用户私有父目录，指定路径 / Explicit private parent|15/25|15/25|15/25|
|f4 用户私有父目录，默认路径 / Default private parent|15/25|15/25|15/25|

Python 3.14 在 Windows 以 `0700` 创建目录时加入 `OWNER RIGHTS` 完全控制。Core 逐级校验安装路径，f2 仍在上级 `tmp` 失败。在用户私有 `.worktrees` 下，用同长度的全新子目录和同一份分片 2 程序运行 `provider_install::tests:: terminal_idle_timeout_patches terminal_reload_releases --test-threads=1`。A 在任务目录加入可继承的 `*S-1-3-4:(OI)(CI)(F)`，B 继承私有父目录权限。ABBA 通过数依次为 0、9、9、0。两次 B 均覆盖无效元数据、暂存中断、非可信权限和目录联接拒绝。`abba` 保存每次 `icacls` 输出的 SHA-256 和通过数。未修改共享权限。

Python 3.14 on Windows gives OWNER RIGHTS full control for mode 0700. Core checks the ancestor chain and f2 still failed at the parent `tmp`. The same shard 2 ran the filters above in fresh, equal-length paths under a private `.worktrees` parent. A added the inheritable OWNER RIGHTS grant shown above only to its own directory. B inherited the private parent ACL. ABBA passed 0, 9, 9 and 0 cases. Both B runs covered bad metadata, interrupted staging, untrusted permissions and junction rejection. The receipt records each ACL listing digest and pass count. Shared permissions stayed unchanged.

在独立树根运行 `PYTHONPATH=qa python -B -m mode_round2.windows_focus "$PINNED" "$FRESH"`。默认在用户目录的 `.worktrees` 下新建临时目录。若指定 `ALEPH_QA_TMP_ROOT`，路径必须尚不存在，父级应为当前用户私有目录。

Run the command above from an isolated tree. The default temporary root is newly created under the user's `.worktrees` directory. An explicit `ALEPH_QA_TMP_ROOT` should be a fresh path under an operator-private directory.
