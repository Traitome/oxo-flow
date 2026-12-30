# 安装 {#installation}

!!! info "中文翻译说明"
    本页由 coding agent 直接依据英文原文逐页翻译；命令、代码、路径和诊断标识符保持不变。如语义存在疑问，请以英文原文为准；欢迎提交术语或译文修正。

    [阅读英文原文](https://oxo-flow-docs.invalid/latest/tutorials/installation/)

本指南介绍在系统中安装 `oxo-flow` 二进制的所有方式。

---

## 要求 {#requirements}

- **操作系统**：Linux（x86_64、aarch64）或 macOS（Apple Silicon、Intel）
- **磁盘空间**：v0.38.1 发布压缩包为 14–17 MB，解压后是单个约 40 MB（38.6 MiB）的 `oxo-flow` 二进制
- **可选**：Rust 工具链（1.98+），仅在用 Cargo 安装或从源码构建时需要

!!! note "运行时依赖"
    oxo-flow 本身没有运行时依赖——它是单个静态二进制。但你的工作流调用的*工具*（如 `bwa`、`samtools`、`GATK`）必须位于 `$PATH` 上，或通过 `.oxoflow` 文件中声明的环境管理器（conda、docker 等）提供。

---

## 方案 1 —— 使用预构建二进制安装 {#option-1-install-from-a-pre-built-binary}

预构建二进制可从 [GitHub Releases](https://github.com/Traitome/oxo-flow/releases) 页面下载。

=== "Linux (x86_64)"

    ```bash
    BASE=https://github.com/Traitome/oxo-flow/releases/download/v0.38.1
    curl -LO $BASE/oxo-flow-v0.38.1-x86_64-unknown-linux-gnu.tar.gz
    tar xzf oxo-flow-v0.38.1-x86_64-unknown-linux-gnu.tar.gz
    chmod +x oxo-flow
    mv oxo-flow ~/.local/bin/
    ```

=== "Linux (aarch64)"

    ```bash
    BASE=https://github.com/Traitome/oxo-flow/releases/download/v0.38.1
    curl -LO $BASE/oxo-flow-v0.38.1-aarch64-unknown-linux-gnu.tar.gz
    tar xzf oxo-flow-v0.38.1-aarch64-unknown-linux-gnu.tar.gz
    chmod +x oxo-flow
    mv oxo-flow ~/.local/bin/
    ```

=== "macOS (Apple Silicon)"

    ```bash
    BASE=https://github.com/Traitome/oxo-flow/releases/download/v0.38.1
    curl -LO $BASE/oxo-flow-v0.38.1-aarch64-apple-darwin.tar.gz
    tar xzf oxo-flow-v0.38.1-aarch64-apple-darwin.tar.gz
    chmod +x oxo-flow
    mv oxo-flow /usr/local/bin/  # Or another folder in your PATH
    ```

=== "macOS (Intel)"

    ```bash
    BASE=https://github.com/Traitome/oxo-flow/releases/download/v0.38.1
    curl -LO $BASE/oxo-flow-v0.38.1-x86_64-apple-darwin.tar.gz
    tar xzf oxo-flow-v0.38.1-x86_64-apple-darwin.tar.gz
    chmod +x oxo-flow
    mv oxo-flow /usr/local/bin/  # Or another folder in your PATH
    ```

两个 `latest` 便捷资产——`oxo-flow-latest-x86_64-unknown-linux-gnu.tar.gz` 和 `oxo-flow-latest-aarch64-apple-darwin.tar.gz`——只为这两个目标平台发布；其他所有平台都使用上面的带版本号文件名。

??? note "验证下载内容及其他目标平台"

    **验证下载内容**（对照随每个发布版提供的 `SHA256SUMS.txt`）：

    ```bash
    BASE=https://github.com/Traitome/oxo-flow/releases/download/v0.38.1
    curl -LO $BASE/SHA256SUMS.txt
    sha256sum -c SHA256SUMS.txt --ignore-missing     # Linux
    shasum -a 256 -c SHA256SUMS.txt --ignore-missing # macOS
    ```

    **其他目标平台**：`gnu` 构建需要 glibc，`musl` 构建为静态链接（Alpine、容器），`armv7` 覆盖 32 位 ARM。桌面用户可能更偏好 `.deb` / `.rpm` / `.AppImage` / `.dmg` 包——参见[桌面应用打包](../how-to/desktop-app.md)。

---

## 方案 2 —— 使用 Conda 安装 {#option-2-install-with-conda}

oxo-flow 已在 bioconda 上打包为 `oxo-flow-cli`：

```bash
conda install -c bioconda oxo-flow-cli
```

`mamba install -c bioconda oxo-flow-cli` 的作用完全相同。

> **Anaconda 服务条款提示**——较新的 Anaconda `conda` 版本（26.1+）要求先接受其默认通道的服务条款，`conda env create` 才会运行，即使环境 YAML 只列出 conda-forge。如果首次 `oxo-flow run` 失败并报 `CondaToSNonInteractiveError`，请接受一次 ToS（或安装 Miniforge3）——参见 [Conda 环境创建失败并报 Anaconda 服务条款（ToS）错误](../how-to/troubleshooting.md#conda-environment-creation-fails-with-anaconda-terms-of-service-tos-error)。

> **版本提示**——在新发布版本刚发布、机器人更新配方尚未落地期间，
> bioconda 配方可能有所滞后。请用 `conda search -c bioconda
> oxo-flow-cli` 查看当前提供的版本；如果它落后于你需要的发布说明，
> 请使用上面的预构建二进制或 `cargo install oxo-flow-cli`（crates.io）安装。

---

## 方案 3 —— 使用 Cargo 安装 {#option-3-install-with-cargo}

### 第 1 步 —— 安装 Rust 工具链 {#step-1-install-the-rust-toolchain}

如果尚未安装 Rust，请使用官方安装器：

```bash
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh
source "$HOME/.cargo/env"
```

### 第 2 步 —— 安装 oxo-flow {#step-2-install-oxo-flow}

```bash
cargo install oxo-flow-cli
```

该命令会构建最新发布版本，并将 `oxo-flow` 二进制放到 `~/.cargo/bin/`。

**验证 PATH**：确保 `~/.cargo/bin/` 在 `$PATH` 中。可这样检查：

```bash
echo "$PATH" | grep -q '.cargo/bin' \
  || echo 'Add to PATH: export PATH="$HOME/.cargo/bin:$PATH"'
```

验证安装：

```bash
oxo-flow --version
# oxo-flow 0.38.1
```

!!! tip "更新"
    运行相同的 `cargo install oxo-flow-cli` 命令即可更新到最新版本。如果有新版本，Cargo 会重新构建。

---

## 方案 4 —— 使用 Docker 运行 {#option-4-run-with-docker}

镜像在每次发布和每次推送到 `main` 时自动发布到 GitHub Container Registry。发布镜像支持多架构（`linux/amd64` + `linux/arm64`），并由经过 SHA256 验证的发布二进制组装。发布镜像通过健康冒烟测试后 `:latest` 才会移动，`:<major.minor>`（如 `:0.38`）跟踪次版本线的最新补丁，`:main` 是从源码编译的多架构开发构建：

```bash
# Web UI at http://localhost:3000
docker run -d --name oxo-flow -p 3000:3000 ghcr.io/traitome/oxo-flow:latest

# Pin a specific release (or track a minor line)
docker run -d -p 3000:3000 ghcr.io/traitome/oxo-flow:0.38.1
docker run -d -p 3000:3000 ghcr.io/traitome/oxo-flow:0.38

# CLI one-shot usage — mount your workflow directory
docker run --rm -v "$PWD:/work" -w /work ghcr.io/traitome/oxo-flow:latest \
  oxo-flow run my-pipeline.oxoflow
```

也可以从仓库检出构建镜像，并使用随附的 Compose 文件启动（服务器监听 3000，数据持久化在 `oxo-flow-data` 卷中）：

```bash
docker build -t oxo-flow .
docker compose up -d
```

两种形式都会转发主机导出的 AI/部署环境变量（`docker-compose.yml` 将其声明为无值 `environment:` 条目），因此 `OXO_FLOW_AI_PROVIDER=claude ANTHROPIC_AUTH_TOKEN=... docker compose up -d` 可原样工作。完整变量参考（包括 Compose AI 提供商配置）见[环境变量](../reference/environment-variables.md)。

!!! note "3000 与 8080 端口"
    Docker 镜像（及其运行的独立 `oxo-flow-web` 二进制）默认在 **3000** 提供 Web UI，而原生 `oxo-flow serve` 命令默认使用 **8080**。两者都遵循 `OXO_FLOW_PORT` 环境变量和 `--port` 标志，因此同时运行时可以统一。

!!! note "数据持久化"
    服务器将数据库存储在容器内 `/app/data`。挂载卷可在重启后保留数据：`-v oxo-flow-data:/app/data`。镜像以 UID 1000 运行——请确保挂载的主机目录对该用户可写。

---

## 方案 5 —— 从源码构建 {#option-5-build-from-source}

克隆仓库并构建工作区：

```bash
git clone https://github.com/Traitome/oxo-flow.git
cd oxo-flow
cargo build --release --workspace
```

!!! note "必须使用 `--workspace`"
    仓库根目录本身也是一个库包（供集成测试使用）。单独运行 `cargo build --release` 只编译该包，**不会**生成 `target/release/oxo-flow`——必须传入 `--workspace` 才能构建所有 crate。

二进制位于 `target/release/oxo-flow`。复制到 `$PATH` 中的目录：

```bash
cp target/release/oxo-flow ~/.local/bin/
```

!!! note "源码检出需要先构建前端才能使用 Web UI"
    `cargo build` 不会构建 Web UI（SPA）。源码检出只提交了 `crates/oxo-flow-web/static/index.html` 及其 SVG 图标；`static/assets/` 下的 JS/CSS 包是被 gitignore 的构建产物。在源码检出中运行 `oxo-flow serve` 之前，请先构建前端（需要 Node.js 和 npm）：

    ```bash
    make frontend-build   # runs: cd frontend && npm install && npm run build
    # or:
    cd frontend && npm install && npm run build
    ```

    跳过此步骤时，`oxo-flow serve` 会给出缺失资源警告并提供可操作的 `SPA not built` 页面，而不是空白页；CLI 本身不受影响。资源解析链和重启行为见 [`serve` → 输出](../commands/serve.md#output)。

### 开发构建 {#development-build}

开发期间为加快编译（不进行优化）：

```bash
cargo build --workspace
# Binary at: target/debug/oxo-flow
```

---

## 可选依赖 {#optional-dependencies}

### Graphviz（用于可视化） {#graphviz-for-visualization}

`oxo-flow graph` 命令以 [DOT 格式](https://graphviz.org/doc/info/lang.html)输出工作流。要将图渲染为图像（PNG、SVG 等），需要安装 **Graphviz**。

=== "macOS"

    ```bash
    brew install graphviz
    ```

=== "Linux (Ubuntu/Debian)"

    ```bash
    sudo apt install graphviz
    ```

=== "Linux (RHEL/Fedora/CentOS)"

    ```bash
    sudo dnf install graphviz   # or: sudo yum install graphviz
    ```

=== "Conda"

    ```bash
    conda install -c conda-forge graphviz
    ```

---

## Shell 补全 {#shell-completions}

oxo-flow 可为 Bash、Zsh、Fish、Elvish 和 PowerShell 生成补全：

=== "Bash"

    ```bash
    oxo-flow completions bash > ~/.local/share/bash-completion/completions/oxo-flow
    ```

=== "Zsh"

    ```bash
    oxo-flow completions zsh > ~/.zfunc/_oxo-flow
    # Add to .zshrc: fpath+=~/.zfunc && autoload -Uz compinit && compinit
    ```

=== "Fish"

    ```bash
    oxo-flow completions fish > ~/.config/fish/completions/oxo-flow.fish
    ```

=== "Elvish"

    ```bash
    oxo-flow completions elvish > ~/.config/elvish/lib/oxo-flow.elv
    ```

=== "PowerShell"

    ```powershell
    oxo-flow completions powershell > $PROFILE\..\Completions\oxo-flow.ps1
    # Add to $PROFILE: . $PROFILE\..\Completions\oxo-flow.ps1
    ```

---

## 验证安装 {#verify-installation}

安装后确认一切正常：

```bash
# Check version
oxo-flow --version

# Show help
oxo-flow --help

# Initialize a test project
oxo-flow init my-test-pipeline
cd my-test-pipeline
oxo-flow validate my-test-pipeline.oxoflow
```

预期输出：

```
✓ my-test-pipeline.oxoflow — 1 rule, 0 dependencies
```

---

## 下一步 {#next-steps}

- [快速开始](./quickstart.md) —— 5 分钟运行一个工作流
- [你的第一个工作流](./first-workflow.md) —— 从零构建流水线
