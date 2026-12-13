# #30 原生安装事务与只读核验 / Native installation transaction and read-only verification

基线为 `e3e9948a3b`。本轮收紧 Desktop 助手事务和 macOS 只读 QA。三平台正式安装仍不可用。已有的系统安装服务需要能绑定批准的工件并提供独立证据，才可接入批准流程。 [批准计划 / Approved plan](../plans/2026-12-12-shell-native-auth.md#task-7-安装事务--installation-transaction) · [前序交接 / Prior handoff](2026-12-14-shell-authority-live.md)

This run starts from `e3e9948a3b` and tightens the Desktop helper transaction and macOS read-only QA. Official installation remains unavailable on all three platforms. An existing system installation service can join the approved flow once it can bind the approved artifacts and supply independent evidence. [Approved plan / 批准计划](../plans/2026-12-12-shell-native-auth.md#task-7-安装事务--installation-transaction) · [Prior handoff / 前序交接](2026-12-14-shell-authority-live.md)

## 事务与证据 / Transaction and evidence

- 库存查找只接收目标、权限范围、包名和依赖名。查询方独立给出版本、摘要、脚本、来源和信任证据。已有精确安装证明时直接返回。需要启动时，先在目标锁内查库存，再读取实际待执行的固定计划，随后在活授权守卫内启动。 / Inventory receives only the destination, privilege scope and package names. It supplies version, digest, script, source and trust evidence independently. Exact installed proof completes an existing installation. When an effect is needed, the helper reads inventory under the destination lock, checks the fixed plan it will execute and starts under the live authority guard. [Desktop helper / Desktop 助手](../../../desktop/shared/src/shell_auth/install.rs)
- macOS 夹具用系统包装工具构建临时未签名包。QA 比对 `Distribution` 的所选组件、路径与版本和实际嵌入的 `PackageInfo`，检查夹具目标、权限与脚本披露，并拒绝额外依赖脚本。`pkgutil` 原生读回固定查询 `/`，校验返回卷、包 ID 和精确版本。 / macOS QA builds a temporary unsigned package using the OS package tools. It compares the selected component IDs, paths and versions in `Distribution` with the embedded `PackageInfo`, verifies the fixture target, privileges and script disclosure, and rejects extra dependency scripts. Native readback queries `/` explicitly and checks the returned volume, package ID and exact version. [QA probe / QA 探针](../../../qa/sandbox/native_install.py)

## 平台接入结论 / Platform connection assessment

| 平台 / Platform | 已查到的入口与缺口 / Available surface and missing evidence |
| --- | --- |
| macOS arm64 27.2.1 | 本机 `launchctl print` 能查询 `system/com.apple.installd` 和 `system/com.apple.system_installd`。本机 `installer(8)` 说明安装命令需要 root。系统卷 `pkgutil` 原生包回执提供 ID 和版本，缺少绑定批准归档摘要及受信来源的交易证据。当前签名发行约定中的 `AlephBridge` 没有实施此安装协议。 / Local `launchctl print` queried both system daemons. The local `installer(8)` manual requires root for installation. The system-volume `pkgutil` receipt provides the package ID and version. Transaction evidence binding it to the approved archive digest and trusted source remains missing. The release's `AlephBridge` lacks this installation protocol. |
| Debian | 源码检查见 `ai.aleph.ShellIdentity1` 的桌面身份和机器密钥契约。安装需要已认证的固定交易、polkit 同意和独立工件证据。现有 `dpkg-query` 探针仅覆盖登记状态和版本。本轮为源码检查及本机夹具。 / Source inspection found desktop identity and key operations in `ai.aleph.ShellIdentity1`. Installation requires an authenticated fixed transaction, polkit consent and independent artifact evidence. The `dpkg-query` probe covers registration status and version. This run used source inspection and local fixtures. |
| Windows | 当前发行约定未登记安装助手。机器 MSI 注册表探针只读取产品标记和版本。仍需 UAC 助手的固定提交及独立工件证据。本轮为源码检查及本机夹具。 / The current release contract has no installation helper. The machine MSI registry probe reads the product marker and version. The fixed UAC helper commit and independent artifact evidence remain open. This run used source inspection and local fixtures. |

本轮未调用安装器、提权、同意窗口、外部服务或密钥操作。`signed_installer()` 当前返回 `Unavailable`。本机服务可查询和版本匹配均属部分证据，安装验收仍为 `unverifiable`。 / This run performed no installation, elevation, consent UI, external service call or key operation. `signed_installer()` returns `Unavailable`. Service visibility and version matches provide partial evidence. Installation acceptance remains `unverifiable`.

## 复现 / Reproduction

从仓库根目录运行。本轮使用本机独立 Cargo target、单构建任务和离线依赖。 / Run from the repository root. This run used a task-local Cargo target, one build job and offline dependencies.

```bash
run_dir=$(mktemp -d)
CARGO_BUILD_JOBS=1 CARGO_TARGET_DIR="$run_dir/target" \
  cargo test --offline --locked -p aleph-desktop --lib shell_auth -- --test-threads=1
python3 -B -m unittest discover -s qa/sandbox -p 'test_native_install.py'
python3 -B qa/sandbox/native_install.py --self-test
# A read-only observation exits 2 and records acceptance as unverifiable.
python3 -B qa/sandbox/native_install.py --native --binary /bin/ls \
  --package com.apple.files.data-template --version 27.2.1 --out "$run_dir/match"
```

- 先测到两项 Rust 反例在基线误报 `Verified`。真实库存摘要与批准摘要不符时预期 `Unknown`，目标锁内库存读取期间计划发生漂移时预期 `Denied`。修复后安装定向 13 通过。Desktop `shell_auth` 49 通过、1 忽略，忽略项需要本构建的官方签署归档。 / Both Rust controls incorrectly returned `Verified` on the baseline. A conflicting inventory digest must return `Unknown` and plan drift during the locked inventory lookup must return `Denied`. After the fix, the install subset passed 13 tests. Desktop `shell_auth` passed 49 tests with one ignored official signed archive test.
- Python 先测到 8 个失败子项，修复后 11 项通过。macOS 实机用 `com.apple.files.data-template` 对照 `27.2.1` 和 `0`，分别返回 `version_matches` 与 `version_mismatch`。两次均退出 2，输出 `unverifiable` 和 `executed: false`。 / Python recorded eight failing subcases before the change and passed all 11 tests afterwards. Native macOS readback of `com.apple.files.data-template` returned `version_matches` for `27.2.1` and `version_mismatch` for `0`. Both runs exited 2 and recorded `unverifiable` and `executed: false`.
