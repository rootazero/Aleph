# Aleph ℵ

**An open-source, self-hosted personal AI operating system.**

[简体中文](README_CN.md) · [Getting started](#getting-started) · [Architecture](#architecture) · [Build from source](#build-from-source) · [MIT license](LICENSE)

Run Aleph on your laptop to organize project notes and save a research workflow for later. Or host Aleph on your own server and connect from a desktop app or browser. To pick up a conversation on another device, connect to the same Core with an identity that has access to the session.

Aleph runs on top of macOS, Windows, and Linux. You choose where the model runs, which capabilities your agent can use, and which devices can connect.

## Why Aleph

- **Choose your models.** Connect a local model server or a cloud API and pick a model for each task. Self-hosting determines where Core runs. If you use a cloud model, the contents of the request still go to that provider.
- **Manage long-term context.** Return to work through session history and review the notes Aleph uses across conversations in the memory vault. [Memory system](docs/reference/MEMORY_SYSTEM.md)
- **Reuse the way you work.** Give the agent instructions through skills, organize multi-step tasks into workflows, and connect external tools over MCP. [Skills](docs/reference/SKILLS_CAPABILITY.md) · [Workflows](docs/reference/WORKFLOW_TEMPLATES.md) · [MCP](docs/reference/MCP_CAPABILITY.md)
- **Choose who can connect.** Run on one machine using only local interprocess communication. Enable a Gateway network listener when you want access from other devices.

## Design philosophy

A Linux user can choose a desktop environment, install a toolkit, or swap a driver. Aleph takes inspiration from that division of responsibilities. The goal is to keep the runtime small and let users install, remove, and replace capabilities independently. Each type of capability has its own lifecycle. Only some implementations support replacement at runtime today.

### What happens if a tool changes while you review a request?

Suppose an agent asks to run a tool. While you review the request, the tool is removed and a different implementation registers under the same ID. Approving the original request cannot authorize the replacement to run it.

**A capability ID identifies what to look up. A lease binds a call to the implementation that lookup selected.** The old lease cannot invoke the replacement. The caller must resolve the capability again, and Core checks the current scope, policy, and implementation state. Policy determines whether you need to approve another request.

[Same-ID replacement checks](docs/superpowers/runs/2026-12-14-capability-lease-identity.md) · [Tests for replacement during approval](src/tools/scoped/tests.rs)

## Architecture

| Component | Responsibility |
| --- | --- |
| Rust Core | Owns sessions, memory, task state, and authorization decisions. |
| Model and thin harness | The model decides what to do next and how to recover from failure. The harness exposes tools, executes authorized calls, and returns results and errors to the model. |
| Capability | Defines the contract for discovering and using capabilities within the caller’s scope. |
| Zahir | Provides Core’s interface for scoped descriptions, resolution, lease validation, and change subscriptions. |
| Provider | Implements a capability. Terminal, browser, and voice providers can run in separate processes. |

[Architecture in depth](docs/reference/ARCHITECTURE.md#capability-plane) · [Capability source](src/capability/) · [Subsystem guide](docs/reference/SUBSYSTEM_ROUTING.md)

### Local and remote access

The desktop app’s Local and Remote modes select which Core to connect to. Desktop IPC and Gateway provide two paths to Core. A browser uses Gateway even when it runs on the same machine as Core.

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

- **Desktop IPC** connects processes running under the same operating system account. IPC-only mode needs no Gateway network port. The browser panel is unavailable in this mode.
- **Gateway** serves remote desktop clients and the Web Panel. For remote access, use an HTTPS address with a trusted certificate and follow the authentication or device pairing prompts.

Both paths can reach the same Core. Switching to a separate Core does not automatically transfer your local sessions or memories.

### Native desktop and web

The desktop app and browser share [one NSH Panel written in TSX](interfaces/panel/). The [desktop host](desktop/nsh-shell/) renders the interface with native NSH controls and handles windows and system integration. Browsers load the web build from Gateway. Both read session and authorization state from Core. System integrations depend on the host.

## Getting started

Choose a release with an NSH desktop bundle from [GitHub Releases](https://github.com/rootazero/Aleph/releases). Extract the entire archive and open Aleph. Keep the bundled server and companion processes alongside the app. If you are upgrading, read the [migration and rollback guide](docs/reference/RELEASE.md) first.

| Desktop release target | Connection modes listed in the [desktop guide](docs/reference/DESKTOP_SHELL.md) |
| --- | --- |
| macOS 14+ arm64 | Local, Remote |
| Linux x64 | Local, Remote |
| Windows x64 | Remote |

Windows Desktop IPC has [passed same-account named pipe checks](docs/superpowers/runs/2026-12-16-shell-accounts.md). Check your release notes for Local mode availability in a particular Windows bundle.

1. **Connect to Core.** In Local mode, the app starts or attaches to a local service. For Remote, choose **Connect to Server…**, enter the HTTPS address of an existing Gateway, and complete the connection prompts.
2. **Configure a model.** Open settings, choose a model provider, enter the endpoint and credentials it requires, and select a chat model.
3. **Start a conversation.** Open a new session and send a message. To continue on a different device, connect to the same Core and open the session with an authorized identity.

**Using a browser?** Open the address of a [Gateway](docs/reference/GATEWAY.md) with the Web Panel enabled. Builds with the embedded panel serve it at `/v1/panel/`. A browser-only device needs no desktop installation.

## Build from source

The repository [pins Rust 1.99.1](rust-toolchain.toml) with the `wasm32-unknown-unknown` target. Install [just](https://github.com/casey/just), [NSH CLI 0.10.0](https://github.com/longbridge/nsh), Bash, Python 3, and Clang with WebAssembly support. Panel tests use Node.js, and the native macOS bridge requires Swift. See the [CI configuration](.github/workflows/aleph-core-ci.yml) for platform dependencies and toolchain setup.

```bash
git clone --recurse-submodules https://github.com/rootazero/Aleph.git
cd Aleph
just shell-dev
```

| Run from the repository root | Purpose |
| --- | --- |
| `just shell-dev` | Build the debug server and companion processes, then launch the NSH desktop development environment. |
| `just dev` | Build and start a debug `aleph-server` with an embedded Web Panel, without launching the desktop app. |
| `just shell-build` | Package the Panel, Core, and companion processes for the current desktop platform. |
| `just panel-tsx-test` | Run shared Panel tests, type checks, and web host tests. |

See the [justfile](justfile) for all commands. Development builds generate NSH web assets and download dependencies on the first run.

## Contributing

Start with the [contributing guide](CONTRIBUTING.md) and [architecture rules](docs/reference/REDLINES.md). Explore [Gateway](src/gateway/) for protocol changes, [provider implementations](crates/) for new capabilities, or [Panel modules](interfaces/panel/modules/) for shared UI changes. Run the checks listed in the [subsystem guide](docs/reference/SUBSYSTEM_ROUTING.md) before submitting changes.

## License

Aleph is available under the [MIT license](LICENSE).
