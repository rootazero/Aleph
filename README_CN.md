# Aleph ℵ

**一个开源、自托管的个人 AI 操作系统。**

[English](README.md) · [快速开始](#快速开始) · [核心架构](#核心架构) · [从源码构建](#从源码构建) · [MIT 许可证](LICENSE)

你可以在笔记本上让 Aleph 整理项目资料，把常用的研究流程保存为工作流。也可以把 Aleph 部署在自己的服务器上，从桌面或浏览器接入。只要连接同一个 Core 并使用有权访问该会话的身份，就能在另一台设备上接着工作。

Aleph 运行在 macOS、Windows 和 Linux 之上。你决定模型在哪里运行、智能体能用哪些能力，以及哪些设备可以接入。

## 为什么选择 Aleph

- **选择模型。** 接入本地模型服务或云端 API，按任务选择模型。自托管决定 Core 在哪里运行。使用云端模型时，请求中的内容仍会发送给相应服务商。
- **管理长期上下文。** 在会话历史中找回工作进度，在记忆库中查看和管理跨会话使用的笔记。[记忆系统](docs/reference/MEMORY_SYSTEM.md)
- **复用工作方法。** 用 Skill 提供任务指引，用工作流组织多步任务，通过 MCP 接入外部工具。[技能](docs/reference/SKILLS_CAPABILITY.md) · [工作流](docs/reference/WORKFLOW_TEMPLATES.md) · [MCP](docs/reference/MCP_CAPABILITY.md)
- **决定接入范围。** 单机使用可以只启用本机进程间通信。需要多台设备访问时，再为 Core 配置 Gateway 网络入口。

## 设计理念

Linux 用户可以选择桌面环境、安装工具包、更换驱动。Aleph 借鉴这种分工，让运行内核保持精简，让具体能力逐步具备独立安装、拆除和替换的条件。不同类型的能力有各自的生命周期，目前只有部分实现支持运行时替换。

### 工具换了，之前的审批还算数吗？

假设智能体请求调用一个工具。你还在查看审批请求时，原工具被卸载，另一个实现用相同的 ID 注册。此时即使你同意原请求，新实现也不能凭这次审批执行。

**能力 ID 标识要找的能力，调用租约绑定本次解析得到的具体实现。** 更换实现后，旧租约不能调用新实现。调用方需要重新解析能力，由 Core 按当前作用域、授权策略和实现状态重新校验。是否再次请求人工审批取决于策略。

[同 ID 替换验证记录](docs/superpowers/runs/2026-12-14-capability-lease-identity.md) · [审批期间替换工具的测试](src/tools/scoped/tests.rs)

## 核心架构

| 组成 | 职责 |
| --- | --- |
| Rust Core | 管理会话、记忆和任务运行状态，统一作出授权决定。 |
| 模型与薄 Harness | 模型决定下一步操作和失败后的处理方式。Harness 提供工具，执行获准的调用，把结果和错误返回给模型。 |
| Capability | 定义能力契约，让调用方可以发现并使用当前作用域内可用的能力。 |
| Zahir | Core 内部的能力访问接口，负责按作用域描述和解析能力、校验租约、订阅变化。 |
| Provider | 提供具体实现。终端、浏览器、语音等能力可由独立进程提供。 |

[架构详解](docs/reference/ARCHITECTURE.md#capability-plane) · [能力源码](src/capability/) · [子系统索引](docs/reference/SUBSYSTEM_ROUTING.md)

### 本机与远程

桌面的 Local 和 Remote 决定连接哪个 Core。Desktop IPC 和 Gateway 是访问 Core 的两条通信路径。浏览器即使和 Core 在同一台机器上，也通过 Gateway 访问。

```mermaid
flowchart LR
    L[NSH Desktop · Local] --> I[Desktop IPC]
    R[NSH Desktop · Remote] --> G[Gateway]
    B[Web Panel] --> G
    I --> C[Rust Core]
    G --> C
    C --> Z[Zahir]
    Z --> P[Capability Providers]
```

- **Desktop IPC** 用于同一系统账户下的本机通信。仅启用 IPC 时，无需开放 Gateway 网络端口，浏览器面板也不可用。
- **Gateway** 为远程桌面客户端和 Web Panel 提供网络入口。远程连接使用受信任的 HTTPS 地址，并按提示完成身份验证或设备配对。

图中的两条路径可以通向同一个 Core。切换到另一台独立运行的 Core 不会自动迁移本机的会话和记忆。

### 原生桌面与 Web

桌面和浏览器共用[以 TSX 编写的 NSH Panel](interfaces/panel/)。[桌面宿主](desktop/nsh-shell/)通过 NSH 的原生控件显示界面，负责窗口和系统集成。浏览器加载 Gateway 提供的 Web 构建。两端都从 Core 读取会话与授权状态，系统集成功能随宿主而异。

## 快速开始

从 [GitHub Releases](https://github.com/rootazero/Aleph/releases) 选择提供 NSH 桌面整包的版本，完整解压后打开 Aleph。保留包内的服务和配套进程。旧版用户请先阅读[升级与回退说明](docs/reference/RELEASE.md)。

| 桌面发行平台 | [桌面文档](docs/reference/DESKTOP_SHELL.md)列出的连接模式 |
| --- | --- |
| macOS 14+ arm64 | Local、Remote |
| Linux x64 | Local、Remote |
| Windows x64 | Remote |

Windows 的 Desktop IPC 已有[同账户命名管道的验证记录](docs/superpowers/runs/2026-12-16-shell-accounts.md)。具体发行包的 Local 可用性以该版本说明为准。

1. **连接 Core。** 使用 Local 时，桌面应用启动或接管本机服务。使用 Remote 时，选择 **Connect to Server…**，填写已有 Gateway 的 HTTPS 地址并完成连接。
2. **配置模型。** 在设置中选择模型服务，按需填写服务地址和凭据，再选择对话模型。
3. **试一次对话。** 新建会话并发送一条消息。要从另一台设备继续，连接同一个 Core，使用获准的身份打开该会话。

**使用浏览器**时，打开已启用 Web Panel 的 [Gateway](docs/reference/GATEWAY.md) 地址。使用内嵌面板的构建时，页面入口为 `/v1/panel/`。仅使用浏览器的设备无需安装桌面应用。

## 从源码构建

仓库[固定使用 Rust 1.99.1](rust-toolchain.toml)，包含 `wasm32-unknown-unknown` 目标。准备 [just](https://github.com/casey/just)、[NSH CLI 0.10.0](https://github.com/longbridge/nsh)、Bash、Python 3 和支持 WebAssembly 的 Clang。面板测试用到 Node.js，macOS 原生桥需要 Swift。各平台的系统依赖及工具链安装步骤见 [CI 配置](.github/workflows/aleph-core-ci.yml)。

```bash
git clone --recurse-submodules https://github.com/rootazero/Aleph.git
cd Aleph
just shell-dev
```

| 在仓库根目录运行 | 用途 |
| --- | --- |
| `just shell-dev` | 构建调试版服务和配套进程，启动 NSH 桌面开发环境。 |
| `just dev` | 构建并启动调试版 `aleph-server`，内嵌 Web Panel，无需启动桌面。 |
| `just shell-build` | 构建当前平台的桌面整包，包含 Panel、Core 和配套进程。 |
| `just panel-tsx-test` | 运行共享面板测试、类型检查和 Web 宿主测试。 |

完整命令见 [justfile](justfile)。开发构建会生成 NSH Web 资源，首次构建需要下载依赖。

## 参与贡献

从[贡献指南](CONTRIBUTING.md)和[架构约束](docs/reference/REDLINES.md)开始。修改接入协议可查看 [Gateway](src/gateway/)，扩展能力可查看 [Provider 实现](crates/)，修改跨端界面可查看 [Panel 模块](interfaces/panel/modules/)。提交前按[子系统索引](docs/reference/SUBSYSTEM_ROUTING.md)运行对应检查。

## 许可证

Aleph 采用 [MIT 许可证](LICENSE)。
