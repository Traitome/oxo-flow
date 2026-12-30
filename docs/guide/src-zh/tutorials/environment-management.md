# 环境管理 {#environment-management}

!!! info "中文翻译说明"
    本页由 coding agent 直接依据英文原文逐页翻译；命令、代码、路径和诊断标识符保持不变。如语义存在疑问，请以英文原文为准；欢迎提交术语或译文修正。

    [阅读英文原文](https://oxo-flow-docs.invalid/latest/tutorials/environment-management/)

oxo-flow 支持八种软件环境后端。本教程介绍如何使用每种后端、如何在单条工作流中混合使用，以及如何检查所需环境是否可用。

---

## 支持的后端 {#supported-backends}

| 后端 | 关键字 | 适用场景 |
|---|---|---|
| **Conda** | `conda` | 通过 Bioconda 获取通用生物信息学工具 |
| **Mamba** | `mamba` | 更快的 conda 兼容求解器（libmamba）—— 可直接替代 conda |
| **Pixi** | `pixi` | 快速的 conda 兼容包管理 |
| **Docker** | `docker` | 容器化、可复现执行 |
| **Singularity** | `singularity` | 适合 HPC 的容器（无需 root） |
| **Python venv** | `venv` | 轻量级纯 Python 环境 |
| **System** | *（无 environment 字段）* | 主机 shell 环境 —— 不隔离（默认） |
| **Modules** | `modules` | 用于集群工具链的 HPC 环境模块（Lmod/Environment Modules） |

---

## 逐规则环境声明 {#per-rule-environment-declaration}

`.oxoflow` 文件中的每条规则都可以通过 `environment` 字段声明自己的环境：

```toml
[[rules]]
name = "align"
input = ["reads.fastq.gz"]
output = ["aligned.bam"]
environment = { conda = "envs/alignment.yaml" }
shell = "bwa mem ref.fa reads.fastq.gz | samtools sort -o aligned.bam"
```

如果未指定环境，规则会在系统默认 shell 环境中运行。

---

## Conda {#conda}

生物信息学最常用的后端。指向 YAML 环境文件：

```toml
environment = { conda = "envs/tools.yaml" }
```

YAML 文件遵循标准 conda 格式：

```yaml
# envs/tools.yaml
name: tools
channels:
  - bioconda
  - conda-forge
dependencies:
  - bwa=0.7.19
  - samtools=1.24
```

!!! note "为什么使用 Bioconda？"
    `bioconda` 通道是社区维护的生物信息学软件仓库。它为 `bwa`、`samtools` 和 `GATK` 等工具提供数千个预编译二进制文件，而这些工具从源码安装可能很困难。

oxo-flow 在运行规则的 shell 命令前激活 conda 环境，命令完成后停用。

!!! tip "激活如何工作"
命令通过 `conda run --no-capture-output -n <env-name>` 运行。其中，`<env-name>` 是 YAML 中的 `name:` 加上一个基于文件规范的简短内容哈希后缀。相同 YAML 内容会复用同一环境，即使跨工作流也是如此。面向任务的配置（拉取策略、镜像重试）见[使用环境](../how-to/use-environments.md)。

---

## Mamba {#mamba}

Mamba（或 micromamba）使用与 conda 相同的 YAML 格式，但求解更快。oxo-flow 自动检测可用二进制：

```toml
environment = { mamba = "envs/tools.yaml" }
```

Mamba 是 conda 的直接替代品 —— YAML 文件完全相同。如果系统中只安装了 conda，`mamba` 关键字会自动回退到 conda。

---

## Pixi {#pixi}

[Pixi](https://pixi.sh) 提供快速、基于锁文件且兼容 conda 包的环境管理：

```toml
environment = { pixi = "envs/pixi.toml" }
```

```toml
# envs/pixi.toml
[project]
name = "alignment"
channels = ["bioconda", "conda-forge"]
platforms = ["linux-64"]

[dependencies]
bwa = "0.7.19"
samtools = "1.24"
```

---

## Docker {#docker}

使用 BioContainers 等注册表中的预构建容器镜像：

```toml
environment = { docker = "biocontainers/bwa:0.7.19--h577a1d6_1" }
```

oxo-flow 在容器内运行规则的 shell 命令，并自动挂载工作目录（该目录为读写挂载；从工作目录之外引用的输入以只读方式挂载）：

```bash
docker run --rm --user $(id -u):$(id -g) -v /abs/workdir:/abs/workdir -w /abs/workdir \
  biocontainers/bwa:0.7.19--h577a1d6_1 sh -c 'bash -c "bwa mem ref.fa reads.fastq.gz"'
```

!!! tip "构建时无需守护进程"
    oxo-flow 只在*运行时*需要 Docker。工作流文件本身始终是纯 TOML —— 项目无需 Dockerfile。

---

## Singularity / Apptainer {#singularity-apptainer}

适用于无法使用 Docker 的 HPC 集群：

```toml
environment = { singularity = "docker://biocontainers/bwa:0.7.19--h577a1d6_1" }
```

Singularity 可以直接从 Docker 注册表拉取镜像。工作目录会自动绑定（`apptainer exec --bind /abs/workdir:/abs/workdir <image> <command>`）。如果 `apptainer` 和 `singularity` 都已安装，oxo-flow 优先使用前者。

---

## HPC 模块 {#hpc-modules}

在使用 Lmod / Environment Modules 的集群上，为规则加载工具链模块：

```toml
environment = { modules = ["gcc/11.2.0", "openmpi/4.1.1", "samtools/1.24"] }
```

加载所有列出的模块后，规则 shell 命令会在新 shell 中运行（`module load <modules> && <command>`），因此已加载的环境不会在规则结束后保留。这是使用集群管理员维护的软件栈的标准方式。

---

## Python venv {#python-venv}

对于只需要 Python 包的规则：

```toml
environment = { venv = "venv/", venv_requirements = "envs/requirements.txt" }
```

```text
# envs/requirements.txt
pandas>=2.0
matplotlib>=3.8
```

oxo-flow 在 `venv` 目录创建（或复用）虚拟环境，并在执行规则前安装 `venv_requirements` 列出的包。规则命令在激活 venv 后运行（`source venv/bin/activate && <command>`）。

---

## 混合环境 {#mixing-environments}

同一条工作流可以为不同规则使用不同环境：

```toml
[[rules]]
name = "align"
environment = { docker = "biocontainers/bwa:0.7.19--h577a1d6_1" }
# ...

[[rules]]
name = "call_variants"
environment = { conda = "envs/gatk.yaml" }
# ...

[[rules]]
name = "plot_results"
environment = { venv = "venv/", venv_requirements = "envs/requirements.txt" }
# ...
```

每条规则都会独立激活自己的环境，因此可以在不产生冲突的情况下为每个步骤选择最合适的工具。

---

## 默认环境 {#default-environment}

在 `[defaults]` 部分设置默认环境，无需为每条规则重复：

```toml
[defaults]
threads = 4
environment = { conda = "envs/base.yaml" }

[[rules]]
name = "step_a"
# Uses the default conda environment
# ...

[[rules]]
name = "step_b"
environment = { docker = "custom/image:latest" }
# Overrides the default with Docker
# ...
```

---

## 检查环境 {#checking-environments}

运行工作流前，确认所有所需环境后端可用：

```bash
# List available backends on this system
oxo-flow env list
```

```
oxo-flow v0.38.1 — Rust-native bioinformatics pipeline engine
https://github.com/Traitome/oxo-flow
Available environment backends:
  ✓ system
  ✓ mamba
  ✓ conda
  ✓ docker
  ✓ venv
```

输出取决于系统 —— 命令只列出当前机器上已安装的后端，完全省略不可用的后端。两行横幅只在交互式终端打印。所有输出（横幅和后端列表）都进入 **stderr**；请使用 `2>` 或 `2>&1` 捕获，因为 stdout 保持为空。

检查特定工作流中的所有环境是否有效：

```bash
oxo-flow env check my-pipeline.oxoflow
```

```
oxo-flow v0.38.1 — Rust-native bioinformatics pipeline engine
https://github.com/Traitome/oxo-flow
  ✓ align (docker)
  ✓ call_variants (conda)
  ✓ plot_results (venv)
Note: env check is a static check — it verifies backend availability and declared spec files, not environment creation; creation (solver resolution, downloads, and Anaconda Terms of Service acceptance) is verified only at run time, by the first run.
```

与 `env list` 一样，所有输出都进入 stderr。该检查是静态的：它报告就绪情况，而非环境创建一定成功——求解器、网络以及 Anaconda 服务条款失败会在首次 `run` 时暴露（参见 [Conda 环境创建失败并报 Anaconda 服务条款（ToS）错误](../how-to/troubleshooting.md#conda-environment-creation-fails-with-anaconda-terms-of-service-tos-error)）。

---

## 下一步 {#next-steps}

- [使用环境](../how-to/use-environments.md) —— 每种后端的详细操作指南
- [在集群上运行](../how-to/run-on-cluster.md) —— 在 HPC 上使用 Singularity 容器
- [环境系统](../reference/environment-system.md) —— 架构参考
