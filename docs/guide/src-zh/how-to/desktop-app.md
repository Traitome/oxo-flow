# 桌面应用打包 {#desktop-app-packaging}

!!! info "中文翻译说明"
    本页由 coding agent 直接依据英文原文逐页翻译；命令、代码、路径和诊断标识符保持不变。如语义存在疑问，请以英文原文为准；欢迎提交术语或译文修正。

    [阅读英文原文](https://oxo-flow-docs.invalid/latest/how-to/desktop-app/)

桌面应用以**单一产品文件**发布：`oxo-flow-desktop` 二进制包含工作流引擎、Web 服务器和 SPA 前端（通过 `oxo-flow-web`），并在**原生操作系统 webview 窗口**渲染界面 —— 不涉及外部浏览器。

## 工作原理 {#how-it-works}

```
oxo-flow.app (macOS)
└── Contents/MacOS/oxo-flow      # the desktop shell binary (wry + tao)
    └── Contents/Resources/static/       # SPA assets, served by the shell
    └── Contents/Resources/oxo-flow.icns # app icon
```

启动时 shell 二进制：

1. 将**工作目录锚定**到 `~/.oxo-flow/desktop` —— 存储 SQLite 数据库、日志和工作区文件的每用户数据目录（见下文）；
2. 在该目录获取**单实例锁**（第二次启动快速失败并给出明确错误，而不是损坏数据库）；
3. 选择空闲回环端口，在私有 tokio 运行时启动 axum Web 服务器（`oxo-flow-web`，个人模式 —— 仅回环）；
4. **等待监听器**接受 TCP 连接（避免首次页面加载与服务器启动竞争），然后
5. **打开原生 webview 窗口**（macOS 使用 WKWebView、Windows 使用 WebView2、Linux 使用 WebKitGTK —— 通过 `wry` crate），指向服务器 URL；
6. **窗口关闭时退出**，关闭内嵌服务器。

关闭窗口就是应用生命周期：不会留下后台服务器进程。内嵌服务器崩溃时窗口关闭，应用非零退出，而不是冻结在陈旧页面。看门狗任务让服务器与 `SIGINT`/`SIGTERM` 竞争，因此 `kill` 和 Ctrl-C 也能干净关闭应用 —— 包括 Linux 上缓慢冷启动 GTK/webkit 期间到达的信号，此时会优雅退出，而不是产生虚假启动错误。

## 数据目录与生命周期 {#data-directory-and-lifecycle}

所有桌面状态位于 **`~/.oxo-flow/desktop`**（遵循 CLI 的 `~/.oxo-flow` 约定）：

| 路径 | 内容 |
|---|---|
| `~/.oxo-flow/desktop/oxo-flow.db` (+ `-wal`/`-shm`) | SQLite 数据库 |
| `~/.oxo-flow/desktop/logs/` | 服务器和审计日志 |
| `~/.oxo-flow/desktop/workspace/` | 运行工作区 |
| `~/.oxo-flow/desktop/oxo-flow.desktop.lock` | 单实例锁 |

锁是进程生命周期内持有的建议性 `flock` —— 应用崩溃时操作系统自动释放，无需清理陈旧锁。关闭窗口向进程发送 `SIGTERM`，触发服务器优雅关闭（刷新审计日志、完成在途请求）后退出；外部 SIGTERM/SIGINT 同样如此。

两个体验细节：

- **Finder 启动 `.app` 时 `cwd=/`**，服务器无法在此创建 SQLite 数据库。shell 在任何启动前将工作目录锚定到上述数据目录 —— 状态绝不会散落到应用偶然启动的目录。
- **外部链接在系统浏览器打开。** 导航处理器将应用窗口限制在自身回环源；其他内容（UI 中 GitHub/文档链接）交给平台打开器 —— macOS 使用 `open`、Linux 使用 `xdg-open`、Windows 使用 `explorer`（不是会重新解析命令行的 `cmd /c start`）。`target="_blank"` 链接和 `window.open` 调用同样处理。窗口本身绝不会导航离开界面。

渲染保持在操作系统 webview（不是捆绑浏览器，也不是 Electron）：DAG 画布（React Flow）和 CodeMirror 编辑器运行在平台自身引擎上，与发布服务器提供的完全相同。

## 前提条件 {#prerequisites}

1. 先构建前端 —— 仓库提交的 `crates/oxo-flow-web/static/` 目录只包含 `index.html` 和 svg 图标；JS/CSS 包是被 gitignore 的构建产物，因此**必须**构建前端（新检出的 `crates/oxo-flow-web/static/assets/` 为空，打包脚本在 `index.html` 引用的资源缺失时会失败）：

   ```bash
   cd frontend && npm install && npm run build && cd ..
   ```

2. 桌面 crate **排除在 cargo 工作区之外**（tao/wry 需要 GUI 工具链 —— Xcode SDK、WebKitGTK —— 无头构建和 CI 测试作业不能拉入）。使用独立 cargo 调用构建：

   ```bash
   cd crates/oxo-flow-desktop
   cargo build --release
   # → target/release/oxo-flow-desktop
   ```

平台说明：macOS 需要 Xcode CLI（`xcode-select --install`）；Linux 需要 WebKitGTK 4.1 开发文件（Debian/Ubuntu 为 `libwebkit2gtk-4.1-dev`），Wayland 还需常规 GTK 缩放环境变量；Windows 需要 WebView2 运行时（Windows 10/11 预装）和 MSVC Build Tools。

## macOS（.app + .dmg） {#macos-app-dmg}

GitHub 发布版提供 CI 用 `scripts/package-macos-app.sh` 构建的 `.app` + `.dmg`（包含桌面 shell 二进制、图标、SPA、`Info.plist` 和临时签名）。若要在不打包的情况下本地运行 shell：

```bash
cd crates/oxo-flow-desktop && cargo run --release
```

组装与 CI 相同的包（`.app` + 临时签名 + `.zip` + `.dmg`），在完成上文的前端和桌面 shell 构建后使用打包脚本——CI 与本地构建共享的单一打包路径：

```bash
make bundle-macos
# or, with both artifacts already built:
bash scripts/package-macos-app.sh '' "v<version>" dist
```

脚本在仓库根目录写入 `oxo-flow.app`，并生成产物 `dist/oxo-flow-<label>-desktop-<target>-app.zip` 和 `dist/oxo-flow-<label>-desktop-<target>.dmg`（未传目标三元组作为第一参数时 target 为 `host`）。包内包含：

- `Contents/MacOS/oxo-flow` —— 桌面 shell 二进制
- `Contents/Resources/static/` —— 已构建的 SPA（脚本验证 `index.html` 引用的资源存在；前端未构建时失败并提示 `npm run build`）
- `Contents/Resources/oxo-flow.icns` —— 应用图标
- `Contents/Info.plist` —— 包元数据（`CFBundleIdentifier` `org.oxoflow.oxoflow`、`CFBundleExecutable` `oxo-flow`、`CFBundleIconFile` `oxo-flow`、`CFBundleShortVersionString` 来自版本标签参数，如 `vX.Y.Z` → `X.Y.Z`）

脚本是幂等的：重建前删除旧的 `oxo-flow.app` 以及旧 `.zip`/`.dmg` 产物，并执行临时签名（`codesign --force --deep --sign -`），因此运行两次不会嵌套 `Resources/static/static` 或留下陈旧产物。

`.app` 自包含：拖到 /Applications，双击即在原生窗口打开界面。数据（SQLite + 工作区）位于 `$HOME`（见上述 `cwd=/` 说明）。

### 安装与首次运行（macOS） {#install-and-first-run-macos}

1. **不要在 DMG 内双击应用。** 先打开 DMG，将 `oxo-flow.app` 拖入 `/Applications`，再从那里启动。从下载的 DMG 原地启动的应用会在完成启动前被 Gatekeeper 评估，可能挂起或被报告损坏。

2. **首次启动 —— Gatekeeper。** 发布包采用临时签名（没有 Apple Developer ID —— 项目无法从 CI 发布 Developer ID 证书）。Gatekeeper 将下载的临时签名应用视为不受信任，首次启动需选择以下方式之一：

   - **推荐** —— 一次性清除下载隔离属性，之后正常启动：

     ```bash
     xattr -dr com.apple.quarantine /Applications/oxo-flow.app
     open /Applications/oxo-flow.app
     ```

   - 或在 Finder 中右键（Control-click）`oxo-flow.app` → **打开** → 确认对话框点击 **打开**。（注意：macOS 26 上右键打开绕过不再对每个应用存在；上述 `xattr` 命令始终有效。）

   如果系统报告 **“oxo-flow.app is damaged and cannot be opened”**（或“is damaged”），这是 Gatekeeper 拒绝未签名下载 —— 修复方法是上述 `xattr` 命令。Apple Silicon 上未签名或签名不正确的 arm64 应用显示此“损坏”错误，而不是 Intel 上的“未识别开发者”提示。清除隔离属性是唯一可靠补救；仅启用“允许任何来源”（`sudo spctl --master-disable`）不足。

   下载的 DMG 本身带隔离属性；上述命令针对已安装应用清除。也可打开 DMG 前对 DMG 清除：

   ```bash
   xattr -dr com.apple.quarantine ~/Downloads/oxo-flow-*.dmg
   ```

3. **首次启动可能较慢**，macOS 正在索引应用；之后启动即时完成。

### macOS 细节 {#macos-specifics}

- **图标**：包内提供 `Contents/Resources/oxo-flow.icns`（由 `logo.svg` 渲染，仓库存储为 `assets/oxo-flow.icns`），`Info.plist` 声明 `CFBundleIconFile`。
- **签名**：CI 在创建 DMG 前对包临时签名（`codesign --force --deep
  --sign -`）。这使应用内部一致 —— Mach-O、`Info.plist` 和资源在同一签名下密封 —— 清除隔离属性后可防止“损坏”分类。它**不是** Developer ID 签名：Gatekeeper 仍阻止带隔离下载；未来公证流程（Developer ID 证书）将完全移除隔离变通。

## Linux（.deb / .rpm / .AppImage） {#linux-deb-rpm-appimage}

`make` 目标会先运行 `bundle-static`；直接调用 `cargo bundle` 时必须先构建前端（`cd frontend && npm install && npm run build`）—— 仓库提交的 `crates/oxo-flow-web/static/` 只含 `index.html` 和 svg 图标，JS/CSS 包是被 gitignore 的构建产物。

```bash
make bundle-deb    # Debian/Ubuntu package
make bundle-rpm    # RHEL/Fedora package
# or directly (after building the frontend):
cargo bundle --release --format deb
```

```bash
sudo dpkg -i target/release/bundle/deb/oxo-flow_*.deb
oxo-flow serve --open
```

Linux 桌面条目（deb/rpm/AppImage）仍启动 `oxo-flow serve --open`，在系统浏览器打开界面 —— 原生窗口 shell 的发布打包目前仅覆盖 macOS。若要在 Linux 上使用窗口 shell，请安装 `libwebkit2gtk-4.1-dev` 并直接运行桌面 crate（crate 本身跨平台；已在 Linux X11/Xvfb 验证）：

```bash
cd crates/oxo-flow-desktop && cargo run --release
```

## Windows {#windows}

**支持状态：源码兼容，未构建，未测试。** 请准确理解：

- **可编译。** 桌面 crate 包含 Windows 代码路径（`crates/oxo-flow-desktop/src/main.rs` 中的 `#[cfg(windows)]`：使用 `USERPROFILE` 而非 `HOME`，使用 `explorer` 而非 `cmd /c start`），wry 在 Windows 面向 WebView2。没有 CI 作业在 Windows 构建，因此“可编译”是关于源码的声明，不是已验证构件。
- **不发布包。** 发布流水线不构建 Windows 安装器（`cargo-bundle` 的 `msi` 格式需要 Windows 主机，且没有 Windows CI runner）。Windows 用户通过 WSL2 运行 Linux 二进制。
- **无 Windows 生命周期测试。** 下述生命周期冒烟测试是 POSIX bash 脚本 —— 使用 `flock`、`SIGTERM` 和无头 Linux 上的私有 Xvfb 显示，这些在 Windows 均不存在。无法按原样在 Windows 运行，且没有 Windows CI runner，因此 Windows 桌面生命周期**未测量**。

要在 Windows 手工尝试 shell，需在构建上述 SPA 后独立调用 cargo（`cd crates/oxo-flow-desktop && cargo build --release`）；需要 WebView2 运行时（Windows 10/11 预装）和 MSVC Build Tools。`desktop-smoke.sh` 断言的三项属性可用以下 PowerShell 草图检查（手工、未验证 —— Windows 无 SIGTERM，干净退出检查是“关闭窗口”而非信号）：

```powershell
$bin = "crates\oxo-flow-desktop\target\release\oxo-flow-desktop.exe"
$home_tmp = New-Item -ItemType Directory -Path (Join-Path $env:TEMP ([guid]::NewGuid()))
# USERPROFILE is the Windows equivalent of the script's isolated HOME.
$env:USERPROFILE = $home_tmp; $env:HOME = $home_tmp
$p = Start-Process $bin -PassThru
# 1. the shell anchors its data dir and brings up the embedded server
$data = Join-Path $home_tmp ".oxo-flow\desktop"
while (-not (Test-Path (Join-Path $data "oxo-flow.db"))) { Start-Sleep -Milliseconds 500 }
# 2. a second launch must refuse the single-instance lock
$p2 = Start-Process $bin -PassThru -Wait
if ($p2.ExitCode -eq 0) { throw "second instance should have refused the lock" }
# 3. close the window (the documented shutdown path) and confirm exit
Stop-Process $p  # window close; no SIGTERM on Windows
```

此变体仅为完整性而提供，**不由 CI 运行**；在 Windows runner 和冒烟测试的 `pwsh` 移植存在前，任何 Windows 结果都应视为未验证。

## 验证 {#verification}

打包后验证 shell 无需源码检出即可启动服务器并提供 SPA（shell 相对于可执行文件解析 `static/`，与独立服务器查找方式相同）：

```bash
APP="oxo-flow.app/Contents/MacOS/oxo-flow"
"$APP" &            # opens a native window; server on an ephemeral port
lsof -p $! | grep -m1 TCP     # shows the loopback listener
```

验证包签名和图标：

```bash
codesign -dv --verbose=4 oxo-flow.app        # Signature=adhoc
plutil -lint oxo-flow.app/Contents/Info.plist
```

### 生命周期冒烟测试 {#lifecycle-smoke-test}

`scripts/desktop-smoke.sh`（也称 `make desktop-smoke`）证明 shell 生命周期，不触碰真实数据目录：

```bash
make desktop-smoke          # builds crates/oxo-flow-desktop, then runs the smoke
```

它将 `HOME` 指向临时目录启动二进制，并依次断言：

1. shell 创建 `~/.oxo-flow/desktop/oxo-flow.desktop.lock` 和 `oxo-flow.db`（内嵌服务器已进入启动路径）；
2. 针对同一数据目录第二次启动非零退出，并显示 `another oxo-flow desktop instance is already running`；
3. `SIGTERM` 以退出码 0 终止 shell，且不留下孤立内嵌服务器。

需要已登录桌面会话。无头 Linux 上脚本启动私有 Xvfb 显示（使 `SIGTERM` 仍到达桌面进程本身），无显示工具时退出 77（跳过，绝非静默通过）。CI 在 `ubuntu-latest` 的 `desktop` 作业安装 WebKitGTK 和 xvfb 后运行同一脚本；该作业路径限定于 `crates/oxo-flow-desktop/**` 和 `scripts/desktop-smoke.sh`。

此冒烟测试**不**验证：渲染的 webview 内容或任何像素、`.app`/`.deb` 打包、WebKit 版本兼容性或 Windows。窗口内容由针对同一 SPA 的 Playwright 浏览器套件间接覆盖；打包由发布作业验证。

## GitHub 发布资产 {#github-release-assets}

每个标签发布版由 CI（非手工）发布桌面包和原始压缩包：

| 资产 | 平台 |
|---|---|
| `oxo-flow-<ver>-desktop-x86_64-apple-darwin.dmg` / `-desktop-…-app.zip` | macOS Intel（Apple Silicon 上通过 Rosetta） |
| `oxo-flow-<ver>-desktop-aarch64-apple-darwin` / `-desktop-…-app.zip` | macOS Apple Silicon |
| `oxo-flow-<ver>-desktop-amd64.deb` | Debian / Ubuntu（菜单项打开系统浏览器；原生窗口需桌面 crate） |
| `oxo-flow-<ver>-desktop-x86_64.rpm` | RHEL / Fedora / CentOS（菜单项打开系统浏览器；原生窗口需桌面 crate） |
| `oxo-flow-<ver>-desktop-x86_64.AppImage` | 任意 Linux 发行版（菜单项打开系统浏览器；原生窗口需桌面 crate） |
| `oxo-flow-<ver>-<target>.tar.gz` | CLI 二进制，8 个目标（macOS ×2、Linux glibc/musl ×3 架构）—— 用于集群、容器和脚本安装 |
| `oxo-flow-web-<ver>-<target>.tar.gz` | 独立 Web 服务器二进制（无 CLI 子命令）—— 用于仅提供 UI 的部署主机 |
| `SHA256SUMS.txt` | 上述所有资产的校验和 |

### 从压缩包安装 {#install-from-a-tarball}

```bash
curl -LO https://github.com/Traitome/oxo-flow/releases/download/v0.38.1/oxo-flow-v0.38.1-x86_64-unknown-linux-gnu.tar.gz
curl -LO https://github.com/Traitome/oxo-flow/releases/download/v0.38.1/SHA256SUMS.txt
sha256sum -c SHA256SUMS.txt --ignore-missing   # verify before you run it
tar xzf oxo-flow-v0.38.1-x86_64-unknown-linux-gnu.tar.gz
sudo install -m 755 oxo-flow /usr/local/bin/oxo-flow
```

选择匹配机器的目标：glibc 发行版用 `gnu`，Alpine/静态链接用 `musl`，32 位 ARM 用 `armv7`。

```bash
# Linux one-liners
sudo dpkg -i oxo-flow-*desktop*.deb          # Debian/Ubuntu
sudo rpm -i oxo-flow-*desktop*.rpm           # RHEL/Fedora
chmod +x oxo-flow-*desktop*.AppImage && ./oxo-flow-*desktop*.AppImage   # any distro
```

AppImage 启动时运行 `oxo-flow serve --open`；deb/rpm 安装 `/usr/bin/oxo-flow`，SPA 位于 `/usr/share/oxo-flow/static`（通过相对于可执行文件的前端查找解析，无需源码检出）。

## 说明 {#notes}

- **版本**：桌面 crate 按值重复工作区版本（`0.38.1`）—— 它在工作区之外，不继承 `[workspace.package]`；发布时同步升级。
- **数据目录**：桌面应用将所有状态保存在 `~/.oxo-flow/desktop`（数据库、日志、工作区、单实例锁）—— 见上表。CLI 的 `oxo-flow serve` 与桌面 shell 刻意不共享数据目录，因此可并排运行（例如比较发布安装与开发构建）。
- **图标**：应用图标（macOS 为 `assets/oxo-flow.icns`）由 `logo.svg` 渲染并包含在 CI 包中。本地 cargo-bundle 构建时，在 `crates/oxo-flow-cli/Cargo.toml` 的 `[package.metadata.bundle]` 下添加 `icon = ["../../assets/oxo-flow.icns"]`（macOS 用 `.icns`，其他平台用 `.png`/`.ico`）；无图标也能打包。
- **签名**：CI 对 macOS 包临时签名（`codesign --force --deep
  --sign -`）。下载的临时签名应用仍会触发 Gatekeeper —— 见上述安装步骤。Developer ID 证书 + 公证可移除隔离变通；Linux 包应使用 GPG 密钥签名。
