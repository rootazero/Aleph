# NSH Panel 接续提示词 / Resume prompt

重启会话后，在 Aleph 的 `main` 打开本文件，复制下方代码块作为首条任务。 / Restart the session in Aleph on `main` and paste the block below as the first task.

```text
在当前 Aleph 仓库的 main 继续已批准的 NSH Panel 重构。先执行 git status --short --branch，确认当前 checkout 和未提交改动。以 3d4d80fde 为上一轮代码检查点，读取 AGENTS.md 及按需引用的子系统约束，然后读：

- docs/superpowers/specs/2026-11-28-nsh-panel-full-migration-design.md
- docs/superpowers/plans/2026-11-29-nsh-panel-s5-continuation.md
- docs/superpowers/plans/2026-11-28-nsh-panel-production-entry-ledger.md

使用 superpowers:executing-plans 和 verification-before-completion，在 main 逐个完成可独立验证和提交的切片。先做计划第 1 项：给当前 opt-in NSH Web Panel 的 Gateway Logs 实现 /v1/panel/#/dashboard/logs 冷启动与刷新。复用现有 Overview、GatewayLogs 和 Core 已授权的 daemon.logs。补 Web host 与共享 Shell 回归，验证配对、Capability 缺失、授权拒绝和切换身份后旧内容被清除。用实际 Web 包和 Gateway 跑 Chromium 390 px，分别走直连 TLS 和受信代理，核对实际 RPC 和页面，再更新台账并提交。做完首批按计划推进未结 S5 项，平台阻塞时继续独立切片。

已知状态：NSH 锁定 0.7.2。S4 的运行和任务状态恢复已经验收，Chat 文本仍从授权快照读取。候选 TSX 已覆盖大部分核心页面，最后两项为会话文件和 Embedding Provider 切换。Leptos 仍是生产默认；S5、Windows 交互及 Named Pipe、三平台签名包、Web URL/手机和回退验收齐备后才执行 S6。浏览器目标是移除 Leptos/WASM 构建，NSH Web 自身仍需要 nsh.wasm。

测试环境：Linux 只用 Homebrew Lima 的 /Volumes/TBU/Lima/qa-min。Windows 只用 /Volumes/TBU/Parallels/Windows test.pvm，按完整路径确认目标。禁止启动、进入、部署、传输或修改重要个人虚拟机 /Volumes/TBU/Parallels/Windows 11.pvm。异账户必须使用获授权的测试账号。缺少账号或交互会话时如实记录，并继续独立工作。构建和原始 QA 临时产物已清理，从当前源码重建。找不到 nsh 时优先检查 ~/.nsh/bin/nsh；Web 打包前确认 wasm-bindgen CLI 与 Cargo.lock 的版本一致。

以实际生产路由、Core 权限、共享渲染源及真实运行为证。RPC 成功与实际生效分别验证，记录生成的二进制/包身份和平台。默认做本地提交，远端发布另行授权。中文回复，英文代码注释，文档中英双语。
```

The prompt resumes the approved migration on `main`, starts with the opt-in Gateway Logs deep link, keeps test operations on the two dedicated environments and gates the production switch on the existing acceptance criteria.
