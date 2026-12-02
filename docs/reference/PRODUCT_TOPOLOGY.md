# 产品形态与分发拓扑 / Product topology

Aleph 发布 NSH 桌面整包和独立 `aleph-server`。桌面包包含 Core，可切换 Local 和 Remote。发行服务内嵌 NSH Web Panel 以及兼容路径使用的 Leptos/WASM 资产。 / Both deliverables use the same Rust Core. Release servers embed the NSH Web Panel and the assets for the Leptos/WASM compatibility routes.

## 维护单元 / Source units

| 单元 / Unit | 路径 / Path | 职责 / Role |
| --- | --- | --- |
| Panel | `interfaces/panel/`, `interfaces/webchat/` | NSH 共享桌面与 Web 呈现，Leptos 承载兼容路径。 / Shared NSH desktop and Web UI, plus Leptos compatibility routes. |
| Core | `alephcore` → `aleph-server` | 授权、业务数据、代理和 HTTP/WS Gateway。 / Authorization, business state, agents and Gateway. |
| Browser Provider | `crates/aleph-browser-provider/` → `aleph-browser-provider` | 由 Gateway 监督的按需浏览器执行进程，随两种发布产物交付。 / Gateway supervises this on-demand browser execution process. Both distributions ship it. [Browser Provider](BROWSER_PROVIDER.md) |
| Desktop shell | `desktop/nsh-shell/` | NSH 原生宿主、Windows Local WebView2、平台集成和本机服务管理。 / Native host, Windows Local WebView2 and packaged-service lifecycle. |

## 部署方式 / Deployment

- **Local desktop** 在一台电脑上打开 NSH，随包服务默认监听 `127.0.0.1:18790`。 / The packaged server supplies the UI and data.
- **Remote desktop** 在同一个桌面包里选择 Remote。桌面包提供原生 Panel，Gateway 提供业务能力和授权。保存的目标可在重启后复用。 / The package supplies the native Panel, and the remote Gateway supplies business capabilities and authorization. Saving the target carries it across restarts.
- **Headless server** 在 NAS 或服务器上安装独立 `aleph-server`。客户端通过浏览器或 NSH Remote 接入。 / A browser can open the same Panel directly.

Gateway 默认绑定回环地址。远程访问遵循 Gateway 的认证、Origin 检查与 TLS 配置。桌面 Remote 使用系统信任库。 / Remote deployments use the Gateway trust model. [Security](SECURITY.md) · [Desktop connection](DESKTOP_SHELL.md)

## 构建与部署 / Build and deploy

| 改动 / Change | 产物 / Deliverables |
| --- | --- |
| Panel | `just wasm` 后重建服务器，使 `rust_embed` 重新嵌入生产资源。随包服务与独立服务均需更新。 / Rebuild the server after the Panel. |
| Core | 重建服务器及包含它的整包。 / Rebuild the server and its desktop archive. |
| Browser Provider | 通过对应平台的发布流程重建、校验并打包 Provider。 / Rebuild, verify, and package the provider through the target platform's release workflow. [Provider packaging](RELEASE.md) |
| NSH host | `just shell-build` 重建桌面整包。 / Rebuild the desktop archive. |

`just shell-dev` 启动本机开发宿主，`just verify-build` 构建三平台发版候选。macOS、Windows、Linux 使用各自系统 WebView，检查渲染问题时用目标机对应引擎。 / The release matrix publishes desktop archives and standalone binaries for all three platforms. [Release and rollback](RELEASE.md)
