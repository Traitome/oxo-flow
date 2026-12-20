# 中国镜像配置 {#china-mirrors-configuration}





!!! info "中文翻译说明"
    本页由 coding agent 直接依据英文原文逐页翻译；命令、代码、路径和诊断标识符保持不变。如语义存在疑问，请以英文原文为准；欢迎提交术语或译文修正。

    [阅读英文原文](https://traitome.github.io/oxo-flow/latest/how-to/china-mirrors/)

本指南帮助中国用户在使用 oxo-flow 的环境管理和依赖系统时配置软件包镜像，以加快下载。

## 概览 {#overview}

oxo-flow 依赖多个从中国大陆访问可能缓慢的软件包生态系统。配置镜像可显著加快环境创建、容器构建和依赖解析。

| 生态系统 | 用途 | 主要镜像 |
|-----------|---------|---------------|
| Conda / Mamba | 生物信息学工具环境 | 清华 TUNA |
| PyPI (pip) | Python 包 | 清华 TUNA |
| Pixi | 多语言环境 | 清华 TUNA |
| Docker | 容器镜像 | 中科大 / 清华 |
| Cargo (Rust) | Rust crates 索引 | RsProxy / 清华 |
| Git (GitHub) | 咨询数据库、源代码 | 优先 SSH，其次 ghfast.top / gh-proxy |

---

## Conda / Mamba {#conda-mamba}

复制到 `~/.condarc`：

```yaml
channels:
  - conda-forge
  - bioconda
  - defaults
show_channel_urls: true
default_channels:
  - https://mirrors.sustech.edu.cn/anaconda/pkgs/main
  - https://mirrors.sustech.edu.cn/anaconda/pkgs/r
custom_channels:
  conda-forge: https://mirrors.sustech.edu.cn/anaconda/cloud
  bioconda: https://mirrors.sustech.edu.cn/anaconda/cloud
```

替代镜像（大致按 2026-08 在中国大陆服务器上进行目录实时运行测试时观察到的稳定性排序）：

- **南科大**：`https://mirrors.sustech.edu.cn/anaconda` —— 直接下载稳定，无跨镜像重定向。
- **中科大**：`https://mirrors.ustc.edu.cn/anaconda` —— 正常时速度快，但测试期间反复出现抖动窗口（HTTP 000 / “Network is unreachable”）。
- **清华 TUNA**：`https://mirrors.tuna.tsinghua.edu.cn/anaconda` —— repodata 可访问，但软件包文件可能重定向到南大（`mirrors.nju.edu.cn`），测试期间 SSL 握手多次在传输中中断。软件包下载优先选择南科大/中科大。
- **阿里云**：`https://mirrors.aliyun.com/anaconda`（部分地区受地理限制）
- **腾讯云**：`https://mirrors.cloud.tencent.com/anaconda`

> **修改任何内容前**，先运行 `conda config --show-sources`。Miniforge 安装自带 `~/miniforge3/.condarc`，其优先级高于 `~/.condarc` —— 当该自带文件存在时，只把镜像配置写入 `~/.condarc` 会静默失效。请更新 `--show-sources` 列出的首个文件，或删除自带文件。

> **保持工作流仓库与镜像无关。** 镜像配置属于机器（`.condarc` / docker daemon），绝不能写进工作流文件 —— 嵌入镜像 URL 的工作流只能在中国使用，并会破坏其他所有用户的体验。工作流环境文件应声明通道*名称*（`conda-forge`、`bioconda`），由每个用户的 conda 配置解析。

---

## Pip (PyPI) {#pip-pypi}

复制到 `~/.config/pip/pip.conf`（Linux/macOS）或 `%APPDATA%\pip\pip.ini`（Windows）：

```ini
[global]
index-url = https://mirrors.tuna.tsinghua.edu.cn/pypi/web/simple
```

替代方案：`https://mirrors.aliyun.com/pypi/simple/`

---

## Pixi {#pixi}

Pixi 同时使用 conda 和 PyPI 通道。通过 `~/.config/pixi/config.toml` 配置：

```toml
[pypi-config]
index-url = "https://mirrors.tuna.tsinghua.edu.cn/pypi/web/simple"

[mirrors]
"https://conda.anaconda.org/conda-forge" = [
    "https://mirrors.tuna.tsinghua.edu.cn/anaconda/cloud/conda-forge"
]
"https://conda.anaconda.org/bioconda" = [
    "https://mirrors.tuna.tsinghua.edu.cn/anaconda/cloud/bioconda"
]
"https://repo.anaconda.com/pkgs/main" = [
    "https://mirrors.tuna.tsinghua.edu.cn/anaconda/pkgs/main"
]
```

> **注意：** pixi `[mirrors]` 的值必须是字符串**数组** —— 普通字符串会解析失败。

---

## Docker {#docker}

> **警告：** 长期使用的大学注册表镜像（`docker.mirrors.tuna.tsinghua.edu.cn`、`docker.mirrors.ustc.edu.cn`）已于 2024 年停止。社区镜像变化频繁 —— 依赖任何 URL 前请查看最新的社区维护镜像列表。

截至 2026-08 有两个可用方案：

**注册表镜像** —— 配置 `/etc/docker/daemon.json`（全系统 `docker pull`，包括 oxo-flow docker 后端执行的拉取）：

```json
{
  "registry-mirrors": ["https://docker.1ms.run"]
}
```

然后执行 `sudo systemctl restart docker`。`docker.1ms.run` 镜像在目录实时运行测试期间成功拉取了所有 `quay.io/biocontainers` + `quay.io/nf-core` 镜像；腾讯镜像（`mirror.ccs.tencentyun.com`）在大文件上超时，因此被弃用。

**HTTP 代理** —— 在 `~/.docker/config.json` 中设置逐容器代理：

```json
{
  "proxies": {
    "default": {
      "httpProxy": "http://127.0.0.1:7890",
      "httpsProxy": "http://127.0.0.1:7890"
    }
  }
}
```

---

## Cargo (Rust) {#cargo-rust}

Cargo 默认使用稀疏索引（自 Rust 1.68 起）。crates.io 镜像配置，添加到 `~/.cargo/config.toml`：

```toml
[source.crates-io]
replace-with = 'rsproxy'

[source.rsproxy]
registry = 'sparse+https://rsproxy.cn/index/'

[registries.rsproxy]
index = 'sparse+https://rsproxy.cn/index/'

[net]
git-fetch-with-cli = true
```

对于基于 GitHub 的 crates，全局配置 git URL 重写：

```bash
# Use a proxy for GitHub access
git config --global url."https://ghfast.top/https://github.com/".insteadOf "https://github.com/"
```

这也会加快 `cargo audit` 咨询数据库更新。更多代理选项和 SSH 回退见下方 [Git (GitHub)](#git-github)。

---

## Git (GitHub) {#git-github}

**内建回退**：当 oxo-flow 自己克隆 `github.com` 仓库时（`oxo-flow pull gh:owner/repo`、`oxo-flow run gh:owner/repo[@ref]`），会先尝试官方 URL，然后自动回退到 `ghfast.top` 和 `gh-proxy.com` 镜像 —— 无需配置。eval 工具中的社区参考获取也一样：设置 `OXO_GITHUB_MIRROR=https://ghfast.top/`（尾斜杠可选）即可通过镜像；不设置则直接访问 GitHub。

对于自行执行的手动 `git clone` 命令，当基于 HTTPS 的 GitHub 代理（如 `ghfast.top`）缓慢或不可靠时，优先尝试 SSH —— SSH 通常能绕过影响 HTTPS 的相同网络问题：

```bash
git clone git@github.com:Traitome/oxo-flow.git
```

将已有 HTTPS 远程转换为 SSH：

```bash
git remote set-url origin git@github.com:Traitome/oxo-flow.git
```

也可以全局配置 Git 始终将 HTTPS URL 重写为 SSH：

```bash
git config --global url."git@github.com:".insteadOf "https://github.com/"
```

如果 SSH 被封锁，回退到 HTTPS 代理：

```bash
git config --global url."https://ghfast.top/https://github.com/".insteadOf "https://github.com/"
```

常见 GitHub 代理：

| 代理 URL | 说明 |
|-----------|-------|
| `https://ghfast.top/https://github.com` | 快速、可靠 |
| `https://gh-proxy.com/https://github.com` | 通用 |

---

## 验证配置 {#verifying-configuration}

配置镜像后，验证其是否工作：

```bash
# Test conda
conda create -n test-mirror fastqc --dry-run

# Test pixi
pixi init test-mirror && cd test-mirror && pixi add fastqc --dry-run

# Test pip
pip install --dry-run numpy

# Test docker
docker pull hello-world

# Test cargo
cargo search ripgrep
```

---

## 逐工作流配置 {#per-workflow-configuration}

oxo-flow 从逐工作流 conda/pixi 文件读取环境规范。这些文件可以内联通道配置：

```yaml
# envs/fastp.yaml
name: fastp-env
channels:
  - bioconda
  - conda-forge
dependencies:
  - fastp=0.23.4
```

> **不要在此嵌入镜像 URL。** 通道*名称*由每个用户自己的 `.condarc` 解析 —— 同一工作流文件因此可在中国（已配置镜像的机器）和其他地区（默认 anaconda.org）同样工作。内联镜像 URL（`https://mirrors.…/anaconda/cloud/bioconda`）会使工作流只能在该镜像可访问的地方使用，违背可移植性 —— 目录工作流刻意只提供通道名称。
