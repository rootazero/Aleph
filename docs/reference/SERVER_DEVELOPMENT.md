# Server 开发与发布

> 从 [CLAUDE.md](../../CLAUDE.md) 拆分的详细 Server 开发指南。

---

## Server 架构概览

`aleph-server` 是自包含的 Rust 服务，默认在 `18790` 提供 Gateway HTTP/WebSocket，保留客户端 `/ws`，并可打包 `/v1/panel/` 的 NSH Web 界面。/ The Rust `aleph-server` binary provides the Gateway on `18790`, including client `/ws` and the optional bundled NSH Panel at `/v1/panel/`.

核心服务 / Core services
- **Agent Loop**: AI 代理执行引擎
- **Tool System**: 工具调用和执行
- **Memory System**: 向量数据库和事实存储

## 开发环境设置

### 1. 依赖安装

使用仓库锁定的 Rust 工具链。构建 Web Panel 时，按发行工作流安装 NSH 0.8.0 和与 `Cargo.lock` 一致的 `wasm-bindgen-cli`。

Use the repository's pinned Rust toolchain. For Web Panel builds, install NSH 0.8.0 and the `wasm-bindgen-cli` version selected by `Cargo.lock`, as shown in the [release workflow](../../.github/workflows/aleph-app-release.yml).

```sh
rustup target add wasm32-unknown-unknown
```

### 2. 环境变量配置

```bash
# ~/.aleph/config.toml 或环境变量
export ANTHROPIC_API_KEY="your-api-key"
export ANTHROPIC_BASE_URL="https://api.anthropic.com"  # 可选
```

### 3. 数据库初始化

```bash
# Server 首次启动时会自动创建数据库
# 位置：~/.aleph/
mkdir -p ~/.aleph
```

## First start (LAN-trust, no auth)

Aleph has no authentication step — the trust boundary is the network
boundary (see [SECURITY.md#auth-ux](SECURITY.md#auth-ux)).

1. Install the desktop app (.dmg / .msi / .deb) and launch it, or install
   the standalone server via `scripts/install.sh` and run
   `aleph-server start`. The server binds `127.0.0.1` by default — local
   access only.
2. The Panel opens straight into chat; a same-machine browser can hit
   `http://127.0.0.1:18790` (desktop app menu → "Open in Browser" opens it
   for you).
3. To reach the core from a second machine or a phone, set
   `[gateway] host = "0.0.0.0"` in `~/.aleph/config.toml` and point a
   browser or the Aleph Panel thin-shell app at the core's LAN IP. This
   grants every device on the LAN full control of the agent — only enable
   it on a trusted network, or front the core with your own reverse proxy
   / VPN for internet exposure.

## 开发流程

### 快速启动（开发模式）

```bash
# 1. 启动 Server（所有功能始终编译）
cargo run --bin aleph-server

# 2. 后台运行
cargo run --bin aleph-server -- --daemon

# 3. 指定端口
cargo run --bin aleph-server -- --port 8080
```

### 完整开发流程

```bash
# 1. 修改 Core 代码
vim src/gateway/...

# 2. 运行测试
cargo test

# 3. 构建并运行
cargo run --bin aleph-server

# 4. 查看日志
tail -f ~/.aleph/aleph.log  # 如果使用 --daemon
```

## NSH Panel 开发流程 / NSH Panel development

从仓库根目录运行 `just panel-tsx-test`。随二进制打包时，先用 `just panel-tsx-stage` 生成并暂存 NSH Web，然后构建带 `bundled-web-panel` 的 Core。`just build` 和桌面发行构建会调用暂存步骤。

Run `just panel-tsx-test` from the repository root. To bundle the Web Panel, stage the NSH package with `just panel-tsx-stage` before compiling Core with `bundled-web-panel`. The standard `just build` and desktop release builds include staging.

```sh
just panel-tsx-stage
cargo build --locked --release --bin aleph-server --features bundled-web-panel
```

Core 从 `target/nsh-web-panel/` 嵌入发行资源。浏览器使用 `/v1/panel/`。该入口通过 HTTPS 或显式绑定的本机明文回环提供服务。`panel_web_root` 与 `panel_web_preview_bookmarks` 控制相应的别名；关闭时相应别名返回 404。

Core embeds release assets from `target/nsh-web-panel/`. Open `/v1/panel/` over HTTPS or an explicitly bound plaintext loopback listener. The `panel_web_root` and `panel_web_preview_bookmarks` options gate their respective aliases. Disabled aliases return 404. See the [Panel entry and release contract](DESKTOP_SHELL.md) and [Leptos retirement archive](../../archive/removed-leptos-panel/README.md).

### Desktop host / 桌面宿主

`desktop/nsh-shell/` hosts the same Panel served to browsers. `just shell-dev` starts the development app, and `just shell-build` builds the full NSH package with `aleph-server`. / 桌面整包包括服务，运行时可以选择 Local 或 Remote。 [Desktop shell](DESKTOP_SHELL.md)

### Server-Only Build (no desktop app)

```bash
# Build the daemon binary from source
cargo build --bin aleph-server --release
```

End users install the native desktop app (`.dmg` / `.msi` / `.deb` from the
GitHub releases page), which bundles this daemon. The standalone build above
is for headless / development use.

## 发布流程

### 1. 准备发布

```bash
# 确保所有测试通过
cargo test --workspace

# Stage NSH before a bundled Web Panel build.
just panel-tsx-stage
```

### 2. 构建 Release 版本

```bash
# Build the release Core with the staged NSH Web Panel.
cargo build --locked --release --bin aleph-server --features bundled-web-panel

# 查看二进制大小
ls -lh target/release/aleph-server
```

### 3. 验证构建

```bash
# 验证二进制可执行
./target/release/aleph-server --version

# Smoke-test a running bundled Core over its private loopback listener.
curl --fail --show-error http://127.0.0.1:18790/v1/panel/

# 测试运行
./target/release/aleph-server --help
```

### 4. 分发方式

**方式 1: 直接分发二进制**
```bash
# 复制到系统路径
sudo cp target/release/aleph-server /usr/local/bin/

# 或创建符号链接
sudo ln -s $(pwd)/target/release/aleph-server /usr/local/bin/aleph-server
```

**方式 2: 使用 cargo install**
```bash
# 从本地路径安装
cargo install --path core --bin aleph-server

# 安装后位置：~/.cargo/bin/aleph
```

**方式 3: 发布到 crates.io**
```bash
# 1. 更新版本号
vim Cargo.toml  # 修改 version

# 2. 发布
cd core
cargo publish --dry-run  # 预检查
cargo publish            # 正式发布

# 3. 用户安装
cargo install alephcore --bin aleph-server
```

**方式 4: 创建安装包**
```bash
# macOS: 创建 .pkg 或 .dmg
# Linux: 创建 .deb 或 .rpm
# 使用 cargo-bundle 或 cargo-deb
cargo install cargo-deb
cargo deb --package alephcore
```

### 5. 部署配置

```bash
# 创建配置文件
mkdir -p ~/.aleph
cat > ~/.aleph/config.toml << EOF
[agent.main]
provider = "anthropic"
model = "claude-sonnet-4-20250514"

[gateway]
bind = "127.0.0.1"
port = 18790
EOF

# 设置环境变量
export ANTHROPIC_API_KEY="your-api-key"

# 启动服务
aleph --daemon --log-file ~/.aleph/server.log
```

### 6. 系统服务配置

**macOS (launchd)**
```xml
<!-- ~/Library/LaunchAgents/com.aleph.server.plist -->
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>Label</key>
    <string>com.aleph.server</string>
    <key>ProgramArguments</key>
    <array>
        <string>/usr/local/bin/aleph-server</string>
        <string>--daemon</string>
    </array>
    <key>RunAtLoad</key>
    <true/>
    <key>KeepAlive</key>
    <true/>
</dict>
</plist>
```

```bash
# 加载服务
launchctl load ~/Library/LaunchAgents/com.aleph.server.plist

# 启动服务
launchctl start com.aleph.server

# 查看状态
launchctl list | grep aleph
```

**Linux (systemd)**
```ini
# /etc/systemd/system/aleph.service
[Unit]
Description=Aleph AI Server
After=network.target

[Service]
Type=simple
User=aleph
ExecStart=/usr/local/bin/aleph-server
Restart=on-failure
Environment="ANTHROPIC_API_KEY=your-api-key"

[Install]
WantedBy=multi-user.target
```

```bash
# 重载配置
sudo systemctl daemon-reload

# 启动服务
sudo systemctl start aleph

# 开机自启
sudo systemctl enable aleph

# 查看状态
sudo systemctl status aleph
```

## 故障排查

### NSH Panel 问题 / NSH Panel troubleshooting

打包含 Web 界面的 Core 前，检查 `just panel-tsx-stage` 成功并生成 `target/nsh-web-panel/index.html`。出现 404 时，确认 Core 包含 `bundled-web-panel` 或设置了显式资源目录，再核对请求的入口与 HTTPS 或回环监听配置。

Before bundling the UI, check that `just panel-tsx-stage` produced `target/nsh-web-panel/index.html`. For a 404, check the `bundled-web-panel` feature or configured asset directory, the requested entry, and the HTTPS or loopback listener.

### Server 运行问题

**问题：端口被占用**
```bash
# 查找占用进程
lsof -i :18790

# 杀死进程
kill -9 <PID>

# 或使用不同端口
aleph --port 8080
```

**问题：API 密钥未配置**
```bash
# 检查环境变量
echo $ANTHROPIC_API_KEY

# 或检查配置文件
cat ~/.aleph/config.toml

# 设置环境变量
export ANTHROPIC_API_KEY="your-api-key"
```

**问题：数据库损坏**
```bash
# 备份并重建
mv ~/.aleph/sessions.db ~/.aleph/sessions.db.bak
mv ~/.aleph/memory.db ~/.aleph/memory.db.bak

# 重启 Server（会自动创建新数据库）
aleph
```

## 性能优化

### 编译优化

```toml
# Cargo.toml
[profile.release]
opt-level = 3
lto = "fat"
codegen-units = 1
strip = true
panic = "abort"
```

### 运行时优化

```bash
# 增加 Tokio 线程数
TOKIO_WORKER_THREADS=8 aleph

# 调整日志级别
RUST_LOG=info aleph  # 生产环境
RUST_LOG=debug aleph # 调试模式
```
