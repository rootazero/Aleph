# NSH Panel S6 重启提示词 / S6 Resume Prompt

在 Aleph 仓库打开新会话后，复制下方代码块。计划包含双语验收条件。 / Paste the block into a new session opened in the Aleph repo. The linked plan contains bilingual acceptance criteria.

```text
从 Aleph 当前本地 main 开始接续 NSH Panel 迁移。用 superpowers:executing-plans 和 superpowers:verification-before-completion。先读 AGENTS.md、docs/superpowers/plans/2026-11-30-nsh-panel-s6-cutover.md，按它链接的迁移设计、S5 计划、生产入口台账和发行契约推进。该切换按实际验收分段，每个已验证切片提交本地 main，更新台账和回执。

运行 git status --short --branch、git worktree list、git merge-base --is-ancestor 13dd805eb5f9ca9af18d515752557de49ae6ef31 main。上一会话的变更已在本地 main；以此时 HEAD 和台账为准。本地有未推送提交，准备远程构建时用当前提交及 pin 住的 submodule 同步源码并验哈希。用户未授权推送或正式发布。

把 Windows 和 Linux 后续编译与测试迁到 PVE。用已有 SSH 配置和已知主机密钥连接 Windows-test和 Debian-test。两台都已通过只读 SSH 预检，都是 x86_64。验证本次主机、目标架构、工具链和隔离工作目录后再构建。此前 Lima 与专用 Parallels 的 ARM64 回执保留各自范围。个人 Windows VM 禁止接触。macOS 继续用本机。

Windows-test 使用 x64 MSVC。确认 Rust、link.exe、Protobuf、NSH 0.7.2 和构建需要的 clang，从 SSH 运行无 profile 的编译脚本、守卫基线和 CLI 检查。Remote 可见窗口、TokenWall、Chat/IME、保存目标、重启回连和关闭要在已登录且获授权的标准账户桌面验收。Named Pipe 使用专用诊断构建，分别验证同账户、获授权的第二账户、并发和清理。账户或交互会话未满足时记录阻塞，维持 Windows Local 生产守卫，同步推进独立任务。

Debian-test 使用 Debian 13 x86_64。按官方 Linux 发行依赖和 qa/nsh_s3_chat/README.md 配置 NSH、GTK4/WebKitGTK、Xvfb、D-Bus、AT-SPI、窗口管理器、IBus/Pinyin。工作目录和 Cargo target 放磁盘，避免 5.9 GiB 的 /tmp tmpfs。通过 SSH 跑独立显示会话和实际 UI QA。CI 的 Ubuntu 24.04 仍是正式 Linux 构建基线，在 Debian 实装和测试同一正式候选包，记录分发版差异、目标与资产哈希。

先并行收齐 S5 台账、Windows 两道门槛、正式 URL 新旧兼容、390 px/宽屏双 TLS 入口、三平台同版本签名安装与升级、整包回退。用已验收回执精确区分版本、平台和未经验证的部分。Terminal、Viewer、DOM 扩展按消费者独立验证，检查发布、撤销、退出以及用户侧管理仍缺的证据。满足全部前置条件后，分提交切换正式桌面和 Gateway Web 默认入口，再按使用证据退役 Leptos 主入口及相关构建资产。整包与回退回执必须可追溯到提交和 SHA-256。

保留原 Aleph Tauri TokenWall 交互。本机 loopback 无需 Token，LAN/Remote 输入 Token 或配对票据，NSH Panel 授权不依赖 Keychain。Core Token 与配对记录继续存 SQLite。保留 Web 同源 /v1/session、/v1/ws、Cookie、现有来源和可信代理策略。用户回复用中文，代码注释用英文，仓库文档中英双语。
```
