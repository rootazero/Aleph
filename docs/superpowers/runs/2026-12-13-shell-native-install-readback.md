# #30 原生安装版本读回 / Native installation version readback

本轮在 `91e22d2a7b` 起点的 `codex/shell-authority-live-proof` 中实现只读 QA 探针。所有三平台的安装授权终验仍为 `unverifiable`。状态 `version_matches` 表示操作系统的登记版本与给定目标一致。它没有绑定批准交易、本轮变更或安装产物。

This run adds a read-only QA probe on `codex/shell-authority-live-proof`, based on `91e22d2a7b`. Installation authorization remains `unverifiable` on every platform. `version_matches` means the OS registration matches the exact expected version. It does not bind the record to the approved transaction, a change in this run or an installed artifact.

## 读回来源与覆盖 / Readback sources and coverage

| 平台 / Platform | 独立观察 / Independent observation | 本轮覆盖 / Coverage in this run |
| --- | --- | --- |
| macOS | `/usr/sbin/pkgutil --pkg-info-plist` 读取明确给定的系统包回执 ID 和版本。Reads the exact package receipt ID and version. | 原生查询通过匹配、错版本、缺失、非法目标和无目标对照。Native match, mismatch, missing, invalid-target and omitted-target controls. |
| Debian | `/usr/bin/dpkg-query` 读取 `/var/lib/dpkg` 的包名、架构、完整安装状态和精确版本。Reads package name, architecture, fully installed status and exact version in the system database. | 本机用替身覆盖已安装、保留、残留配置、错包、错架构、错版本和损坏记录。Mocked records on macOS. Native Debian is pending. |
| Windows | 按 MSI 产品 GUID 只读查询两个机器注册表视图的 `WindowsInstaller` 和 `DisplayVersion`。Reads only those values in both machine registry views for the exact MSI product GUID. | 本机用替身覆盖唯一、缺失、歧义和无效记录，并核对精确注册表键与两种视图。Mocked records and registry calls on macOS. Native Windows is pending. |

macOS arm64 实测用 `/bin/ls` 作为只读标识对象，`com.apple.files.data-template` 的实际登记版本为 `27.2.1`。匹配、错版本、缺失包、非法包名和未提供目标分别记录为 `version_matches`、`version_mismatch`、`query_failed`、`invalid_target`、`target_not_supplied`。五次均退出 `2` 并输出 `acceptance: unverifiable`。收据包含二进制格式 `mach-o`、SHA-256 和 `executed: false`。查询错误、包名和路径未进入收据。新增回归先在基线上失败（8 项，20 个子用例错误），实现后含旧自测共 10 项通过。

The native arm64 macOS run used `/bin/ls` for file identification. `com.apple.files.data-template` registered version `27.2.1`. The five cases returned `version_matches`, `version_mismatch`, `query_failed`, `invalid_target` and `target_not_supplied`. Each exited `2` and wrote `acceptance: unverifiable`, the Mach-O format, SHA-256 and `executed: false`. Package identifiers, file paths and diagnostics stayed out of the receipt. The new regression cases first failed on the baseline (eight tests, 20 subcase errors). All ten install tests passed after implementation, including the original self-test.

## 复跑与终验前提 / Replay and acceptance prerequisites

```bash
python3 -B -m unittest discover -s qa/sandbox -p 'test_native_install.py'
python3 -B qa/sandbox/native_install.py --self-test
python3 -B qa/sandbox/native_install.py --native --binary /bin/ls \
  --package com.apple.files.data-template --version 27.2.1 --out /tmp/aleph-install-qa-new
```

其他主机选择明确的本机测试包和对应版本。`--out` 必须指向尚未创建的目录。局部证据以固定字段写入 `native-install.json`。正常生成不可验收据退出 `2`，写入失败退出 `1`。`--self-test` 仍只用 macOS 临时包检查无签名、载荷替换、脚本变化和额外依赖。

For another host, select an explicit local test package and its expected version. Supply a new directory to `--out`. The probe writes only fixed fields to `native-install.json`. An unverifiable receipt exits `2`, and an output write failure exits `1`. The macOS self-test still uses temporary packages to check missing signatures, payload replacement, script edits and added dependencies.

终验需要正式签署发行、双向活体验证的 Core／宿主／助手、唯一解锁交互会话、受保护密钥和登记。各平台还需要对应受信助手（macOS 签署助手、Debian polkit 服务、Windows UAC 助手）、锁定的软件源或签名工件、固定版本及依赖、披露的脚本、系统同意后由 Core 复核的一次性提交，以及同一交易的独立结果。应在获准隔离环境中核对允许、拒绝、取消、提交前撤销和已安装时无重复效果。本轮未运行安装器或触发同意。

Final acceptance requires an official signed release, live mutual verification across Core, host and helper, a unique unlocked interactive session, protected keys and enrollment. The platform still needs a trusted signed macOS helper, Debian polkit service or Windows UAC helper, a pinned trusted source or signed artifact, exact dependency versions, disclosed scripts, a one-use commit rechecked by Core after OS consent, and independent evidence tied to that transaction. Run the allow, refusal, cancellation, pre-commit revocation and already-installed/no-duplicate controls in an authorized isolated environment. This run invoked no installer or consent UI.

[批准计划 / Approved plan](../plans/2026-12-12-shell-native-auth.md#task-7-安装事务--installation-transaction) · [交接 / Handoff](../plans/2026-12-13-shell-authorization-handoff.md) · [探针 / Probe](../../../qa/sandbox/native_install.py)
