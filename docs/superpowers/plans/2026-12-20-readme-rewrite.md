# Aleph 双语 README Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 用中英文介绍 Aleph 作为个人 AI 操作系统的价值、能力边界与上手路径。

**Architecture:** 从本机使用与远程访问切入，用同 ID 替换解释能力契约。两版共享架构图、命令与证据，各自按母语写作。

**Tech Stack:** GitHub Markdown、Mermaid、Rust、NSH TSX、just。

**Spec:** [已确认的重写设计](../specs/2026-12-20-readme-rewrite-design.md)

## Global Constraints

- 正文仅修改 `README.md`（英文）和 `README_CN.md`（简体中文）。保留互链、MIT 及原有 `LICENSE` 全文。
- 采用方案 C。区分模块化愿景、当前实现、已发布支持与实测范围。移除旧截图和未经核实的承诺。

## Review Focus

1. Windows 命名管道实现与发行包 Local 支持分别核对。
2. 本机浏览器仍走 Gateway，仅 IPC 模式不能提供 Web Panel。
3. 同 ID 更换实现后旧租约失效，重新解析不等于强制弹窗。
4. 构建描述覆盖 NSH 和伴随进程，避免沿用旧的 WASM 步骤。
5. 语言切换、快速开始、许可和技术参考链接均可达。

---

### Task 1: 同步重写并验证两份仓库首页

**Files:** 修改 `README.md`、`README_CN.md`。只读核验 `LICENSE`、`justfile`、`docs/reference/{ARCHITECTURE,DESKTOP_SHELL,RELEASE}.md`、`desktop/nsh-shell/src/`、`scripts/nsh_package.sh`、`src/capability/{zahir_facade,ownership,provider_registry}.rs`。

**Interfaces:** 输入为设计文档和当前检出的代码、发行说明。输出为双语首页，快速开始锚点分别为 `#getting-started`、`#快速开始`。

- [ ] **1. 记录旧文档缺口。** 运行下方断言，旧版应缺少定位或租约说明。

```bash
python3 - <<'PY'
from pathlib import Path
for name, title, lease, anchor, other in [('README.md','personal ai operating system','lease','#getting-started','README_CN.md'), ('README_CN.md','个人 ai 操作系统','租约','#快速开始','README.md')]:
    text = Path(name).read_text().lower()
    for term in [title,lease,anchor,other.lower(),'zahir','capability','desktop ipc','gateway','nsh','mit','(license)']:
        assert term in text, (name,term)
    assert 'aleph-desktop.png' not in text
PY
```

- [ ] **2. 核实事实。** 比对桌面文档、宿主连接分支和打包脚本，逐平台标出发行支持。逐条追踪 Local、Remote 和本机浏览器三条路径。阅读 `stale_lease_after_owner_bump_fails_and_fresh_resolve_succeeds`、`late_completion_from_replaced_generation_is_rejected` 和同 ID 重新绑定逻辑，确认旧租约不能调用新实现。
- [ ] **3. 编写两版。** 按设计正文第 1 至 5 项组织，给出可用能力实例、接入图、安装入口、源码构建与贡献链接。说明 Core 的状态与授权职责、模型与薄 Harness 分工、Zahir 作用域及 NSH 双端渲染。
- [ ] **4. 验证。** 重跑第 1 步应无异常。用 `just --show shell-dev`、`just --show nsh-dev`、`just --show shell-build`、`just --show dev` 核对实际依赖。逐一解析相对路径与标题锚点，检查图中三条路径、双语命令和平台限制一致。`git diff --check -- README.md README_CN.md` 和 `git diff --exit-code 52202ab10b -- LICENSE` 均应成功。
- [ ] **5. 按路径提交。** `git add -- README.md README_CN.md && git commit -m 'docs: 按个人 AI 操作系统定位重写双语 README' -- README.md README_CN.md`。用 `git show --stat -1` 确认仅包含两份首页。
