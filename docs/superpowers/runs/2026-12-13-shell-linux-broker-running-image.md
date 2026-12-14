# Shell #41A Linux broker 活体映像收据 / Shell #41A Linux broker running-image receipt

## 变更 / Change

基线 `719ebec29b` 已核对固定安装的归档成员、fs-verity、D-Bus owner 和 systemd 单元。此次把这些证据与实际运行映像绑定。客户端向系统总线索取唯一 owner 的 root UID、PID 和 `ProcessFD`，核对 pidfd 的内核 PID 和存活状态，并将 `/proc/<pid>/exe` 的路径、设备号和 inode 与 `/opt/Aleph/aleph-shell-identity` 对照。安装文件先核验 fs-verity 再读取签署归档成员摘要。观察期间保留进程和文件描述符，已有观察在使用前以及响应返回后重新核对身份。固定路径换件、运行映像不匹配、进程退出或证据不可读时拒绝。已有 broker 观察的重新核验失败返回 `Retired`。

The `719ebec29b` baseline checked the fixed installation's archive membership and fs-verity, D-Bus owner, and systemd unit. The client now binds that evidence to the running executable. It requests the unique owner's root UID, PID and `ProcessFD` from the system bus, checks the pidfd's kernel PID and liveness, and compares the path, device and inode of `/proc/<pid>/exe` with `/opt/Aleph/aleph-shell-identity`. The installed file must pass fs-verity before its signed archive member digest is checked. The observation retains the process and file descriptors and checks broker identity again before use and after a reply. Replacement of the fixed pathname, a different running image, exit or unreadable evidence causes rejection. A failed broker identity recheck for an existing observation returns `Retired`.

## Debian 13 原生验证 / Native Debian 13 verification

固定 SSH 别名 `Debian-test` 保持主机公钥严格校验。复用平台收据的 `~/aleph-desktop-peer-41a.gBI6iAs8/full-workspace`，在 Debian GNU/Linux 13 x86_64、内核 `6.12.121+deb13-cloud-amd64`、Rust `1.99.1` 上以普通用户和单编译任务运行。构建未改动主机配置。

The fixed `Debian-test` SSH alias used strict host-key verification. The runs reused `~/aleph-desktop-peer-41a.gBI6iAs8/full-workspace` from the [platform receipt](2026-12-13-shell-live-peer-platform.md) under an unprivileged user on Debian GNU/Linux 13 x86_64, kernel `6.12.121+deb13-cloud-amd64`, and Rust `1.99.1`, with one compile job. The build made no host configuration changes.

```bash
# Red, with the running-image check still passing through
CARGO_BUILD_JOBS=1 nice -n 15 cargo test --locked -j 1 -p aleph-desktop --lib shell_auth_identity_linux_broker_requires_the_installed_running_image
# Green, after applying the running-image check
CARGO_BUILD_JOBS=1 nice -n 15 cargo test --locked -j 1 -p aleph-desktop --lib shell_auth
```

- 红测日志 `broker-image-red.log` 位于该远程目录。实际运行同 UID 测试子进程，传入内容相同但 inode 不同的文件，断言得到 `Ok(())`，预期 `Err(PlatformUnavailable)`。1 项失败，退出码 101。 / The red log `broker-image-red.log` in that remote directory shows that a real same-UID child process was accepted with a byte-identical file on a different inode. The assertion observed `Ok(())` and expected `Err(PlatformUnavailable)`. One failure, exit 101.
- 绿测日志 `broker-image-green.log` 同目录。21 项通过，0 项失败，0 项忽略。正对照为子进程实际映射的文件。负对照覆盖同内容不同 inode、错误 pidfd、固定测试路径原子换件、旧映像仍持有、进程退出与观察失效，以及缺少总线进程凭据。 / The green log `broker-image-green.log` is in the same directory. 21 passed, zero failed, zero ignored. The positive control used the child's actual mapped file. Negative controls covered byte-identical different inodes, the wrong pidfd, atomic replacement of the fixture path while the old executable remained pinned, process exit and observation retirement, and missing bus process credentials.

## 验证边界 / Verification limits

同一普通用户在实际系统总线上读到 systemd 的 `ProcessFD`，但无权读取 root PID 1 的 `/proc/1/exe`。宿主没有 `ai.aleph.ShellIdentity1` owner 或 `/dev/tpmrm0`。未安装服务、改动权限或执行受保护密钥操作。正对照仅证明同 UID 夹具的内核映像检查。正式发布仍需可由客户端安全读取的实际 broker 映像证据、签署且受保护的安装、授权桌面以及 TPM/polkit 后端。映像检查发生在观察和调用边界，证据缺失时保持拒绝。

The same unprivileged account observed systemd's `ProcessFD` on the real system bus, but could not read root PID 1's `/proc/1/exe`. The host had no `ai.aleph.ShellIdentity1` owner or `/dev/tpmrm0`. The run did not install a service, change permissions or exercise protected-key operations. The positive control establishes the kernel image check for a same-UID fixture. Signed acceptance still requires actual broker image evidence the client can safely read, a signed protected installation, an authorized desktop, and the TPM/polkit backend. Image checks occur at observation and call boundaries, with missing evidence causing rejection.
