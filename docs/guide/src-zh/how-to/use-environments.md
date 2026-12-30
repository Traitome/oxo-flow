# 使用环境 {#use-environments}

!!! info "中文翻译说明"
    本页由 coding agent 直接依据英文原文逐页翻译；命令、代码、路径和诊断标识符保持不变。如语义存在疑问，请以英文原文为准；欢迎提交术语或译文修正。

    [阅读英文原文](https://oxo-flow-docs.invalid/latest/how-to/use-environments/)

本指南提供 oxo-flow 支持的环境后端的实用配置。引擎内置八种后端：`conda`、`mamba`、`pixi`、`docker`、`singularity`、`venv`、`modules`（HPC 环境模块）和 `system`（规则未声明环境时的隐式回退）。下文覆盖最常用的后端；`mamba` 与 `conda` 使用相同 YAML 语法，`modules` 接受 HPC 模块名称列表。

---

## Conda 环境 {#conda-environments}

### 创建环境文件 {#create-an-environment-file}

```yaml
# envs/alignment.yaml
name: alignment
channels:
  - bioconda
  - conda-forge
dependencies:
  - bwa=0.7.19
  - samtools=1.24
  - picard=3.1.1
```

### 在规则中引用 {#reference-it-in-a-rule}

```toml
[[rules]]
name = "align"
environment = { conda = "envs/alignment.yaml" }
shell = "bwa mem ref.fa reads.fastq.gz | samtools sort -o aligned.bam"
```

### 工作原理 {#how-it-works}

1. oxo-flow 检查环境是否已存在（以 YAML 规范为键）
2. 不存在则根据 YAML 文件创建
3. shell 命令通过 `conda run --no-capture-output -n <env-name> bash -c 'export PATH="$CONDA_PREFIX/bin:$PATH"; <command>'` 在环境内运行，其中 `<env-name>` 为 YAML 的 `name:` 加简短内容哈希后缀（文件规范为 `<name>-<hash8>`，见工作流格式）—— 因此两个同名但内容不同的 YAML 绝不冲突
4. 环境创建一次，由所有引用相同 YAML 的规则复用

!!! tip "复用环境"
    多条规则可以共享同一 conda YAML 文件。oxo-flow 只创建一次并复用 —— 相同 YAML 内容即使跨工作流也复用同一环境。

---

## Docker 容器 {#docker-containers}

### 使用 BioContainers 镜像 {#use-a-biocontainers-image}

```toml
[[rules]]
name = "align"
environment = { docker = "quay.io/biocontainers/bwa:0.7.19--h577a1d6_1" }
shell = "bwa mem ref.fa reads.fastq.gz | samtools sort -o aligned.bam"
```

### 使用自定义镜像 {#use-a-custom-image}

```toml
environment = { docker = "myregistry.io/my-tools:1.0.0" }
```

### 卷挂载 {#volume-mounting}

oxo-flow 自动将工作目录挂载到容器。输入和输出路径相对于挂载点解析。

### 拉取策略 {#pull-policy}

镜像首次使用时拉取。离线运行请预先拉取：

```bash
docker pull quay.io/biocontainers/bwa:0.7.19--h577a1d6_1
```

裸镜像名称在 Docker Hub 未找到后会自动向 quay.io 重试一次 —— Biocontainers 发布在 quay.io，而非 Docker Hub：

- `biocontainers/bwa:0.7.17` → 重试为 `quay.io/biocontainers/bwa:0.7.17`
- `bwa:0.7.17`（单名称）→ 重试为 `quay.io/biocontainers/bwa:0.7.17`

显式注册表（`quay.io/…`、`docker.io/…`、`localhost:5000/…`）按原样拉取，绝不会被重试覆盖。

---

## Singularity / Apptainer {#singularity-apptainer}

### 从 Docker Hub 拉取 {#pull-from-docker-hub}

```toml
[[rules]]
name = "align"
environment = { singularity = "docker://quay.io/biocontainers/bwa:0.7.19--h577a1d6_1" }
shell = "bwa mem ref.fa reads.fastq.gz > aligned.sam"
```

### 使用本地 SIF 文件 {#use-a-local-sif-file}

```toml
environment = { singularity = "/shared/containers/bwa-0.7.17.sif" }
```

### HPC 注意事项 {#hpc-considerations}

Singularity 是 HPC 集群首选容器运行时，因为：

- 不需要 root 权限
- 与集群调度器集成（SLURM、PBS）
- 自动支持共享文件系统挂载

在集群路径（`run --profile` / `cluster submit`）上，拉取 URI 在提交主机解析为本地 SIF，然后才提交作业，因此计算节点无需注册表访问。对于隔离站点，请预先将 SIF 放到共享文件系统，并通过 `[cluster.singularity_sifs]` 或 `cluster submit --singularity-sif URI=PATH` 映射 URI。参见[在集群上运行](run-on-cluster.md#environment-wrapping)。

---

## Pixi 环境 {#pixi-environments}

### 创建 pixi.toml {#create-a-pixitoml}

```toml
# pixi.toml — at the workflow root (the directory you run oxo-flow from)
[project]
name = "qc-tools"
channels = ["bioconda", "conda-forge"]
platforms = ["linux-64"]

[dependencies]
fastqc = "0.12.1"
fastp = "0.23.4"
```

### 在规则中引用 {#reference-in-a-rule}

`pixi` 值是**清单文件**（`pixi.toml`）路径，相对于工作流根目录：

```toml
[[rules]]
name = "fastqc"
environment = { pixi = "pixi.toml" }
shell = "fastqc input.fastq.gz -o qc/"
```

oxo-flow 运行一次 `pixi install --manifest-path pixi.toml`，然后将命令包装为 `pixi run --manifest-path pixi.toml bash -c '<command>'` —— `bash -c` 包装器使 shell 运算符和多行脚本保留在 pixi 环境内（`pixi run` 是子进程环境，不是 PATH 修改）。

---

## Python 虚拟环境 {#python-virtual-environments}

### 创建 requirements 文件 {#create-a-requirements-file}

```text
# envs/requirements.txt
pandas>=2.0
matplotlib>=3.8
seaborn>=0.13
```

### 在规则中引用 {#reference-in-a-rule_1}

`venv` 值是创建虚拟环境的**目录**；requirements 文件放在独立的 `venv_requirements` 字段（默认为工作目录中的 `requirements.txt`）：

```toml
[[rules]]
name = "plot_results"
environment = { venv = "venv/", venv_requirements = "envs/requirements.txt" }
shell = "python scripts/plot.py --input results.csv --output plot.png"
```

### 工作原理 {#how-it-works_1}

1. oxo-flow 使用 `python3 -m venv` 在指定目录创建 venv（已存在则复用）
2. 使用 pip 安装 requirements 文件中的包
3. shell 命令在激活 venv 后运行（`source <dir>/bin/activate && <command>`）

---

## 集群后端上的环境 {#environments-on-cluster-backends}

本地运行始终在运行 oxo-flow 的机器上执行环境包装器（`docker run`、`singularity exec`、`conda run` 等）。在 **Kubernetes** 集群后端，容器环境改为渲染为 pod 自身的镜像，因此 pod 不需要容器运行时：

| 声明的环境 | Kubernetes 渲染 | 本地运行（不变） |
|---|---|---|
| `docker = "<image>"` | **镜像模式** —— pod `image:` = `<image>`，无包装器 | `docker run` 包装器 |
| `singularity = "docker://<image>"` | **镜像模式** —— pod `image:` = 底层 `<image>` | 在拉取的 SIF 上 `singularity exec` |
| `singularity = "/path/x.sif"` 或其他 URI 方案 | **包装器回退** —— 折叠的 `singularity exec` 在 pod 内运行（无法获得带运行时的基础镜像：添加 `docker` 会使 `kind()` → 镜像模式） | `singularity exec` |
| `conda` / `mamba` / `pixi` | **包装器回退** —— 折叠的运行时包装器在 pod 内运行；同时声明 `docker = "<image with the runtime>"`（这些优先级高于 `docker`） | 原生包装器 |
| `venv` | **包装器回退** —— 激活在 pod 内运行（添加 `docker` 会使 `kind()` → 镜像模式；请烘焙镜像或本地运行） | 原生包装器 |
| `modules` | **包装器回退** —— `module load` 在 pod shell 运行（`modules` + `docker` 被拒绝） | 原生 `module load` |
| 无环境 | **`system`** —— 无包装器；命令在 `ubuntu:latest`（历史 pod 基础镜像）运行 | 主机 shell |

镜像模式在渲染清单 `image:` 字段时应用 `OXO_REGISTRY_MIRRORS`；环境身份（缓存键、运行来源）保留工作流声明的规范，因此镜像与直接拉取结果一致。它还保持本地容器包装器的 shell 契约：pod 启动 `/bin/sh`，规则文本（及每个 Indexed-Job 命令文件）在镜像有 bash 时使用 bash，否则使用 `sh`，因此无 bash 镜像仍能启动，有 bash 镜像保留 `set -euo pipefail`/`[[ ]]` 语义。

回退在 Job 清单中可见（`oxoflow.io/environment-render:
wrapper-fallback`；`system` 规则为 `system`），每个渲染 Job 发一条警告。`OXO_FLOW_K8S_IMAGE_RENDER=0` 可全局强制回退（警告随后说明渲染被禁用，而非不可能）。回退 pod 基础镜像为 `ubuntu:latest`，除非规则同时声明 `docker`：`mamba`/`conda`/`pixi` 优先级高于 `docker`，因此可搭配带运行时基础镜像和包装器运行；本地 SIF 和 `venv` 优先级低于 `docker`（添加镜像会切换到镜像模式），`modules` + `docker` 被拒绝 —— 这三类会渲染并警告，但当前无法在 Kubernetes 执行：请烘焙镜像并声明 `docker = …`，或使用本地/HPC 后端。回退对主动选择退出的 docker 规则（搭配 `OXO_FLOW_K8S_DOCKER_SOCKET=1`）和自行调用 docker 的 `system` 规则也可用。

完整矩阵、来源记录和限制见[在集群上运行 → Kubernetes 容器环境](run-on-cluster.md#container-environments-on-kubernetes)。

---

## 单条工作流混合后端 {#mixing-backends-in-one-workflow}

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
name = "annotate"
environment = { singularity = "docker://ensemblorg/ensembl-vep:112.0" }
# ...

[[rules]]
name = "report"
environment = { venv = "venv/", venv_requirements = "envs/requirements.txt" }
# ...
```

### 单条规则内的优先级与回退 {#priority-and-fallback-within-one-rule}

默认每条规则声明一个后端且不设 `prefer`，直接选择它且无回退；将 `system` 加入 `prefer` 是显式选择启用主机 shell 回退。当工作流确实为同一规则提供两个非等价后端时 —— 例如 pixi 环境加 conda 回退，供未安装 pixi 的机器使用 —— 请列出显式优先级（issue #1605）：

```toml
environment = { pixi = "envs/pixi.toml", conda = "envs/tools.yaml", prefer = ["pixi", "conda"] }
```

解析器按 `prefer` 顺序尝试候选，使用执行主机上首个可用者（Docker 还会检查守护进程响应）；回退由作者显式启用。声明多个后端却没有 `prefer` 是验证错误 `E026`。运维人员可通过 `OXO_FLOW_ENV_PREFER=pixi,conda` 或集群 profile 中的 `[cluster]
environment_prefer = [...]` 全局覆盖顺序，无需编辑工作流；覆盖会替换作者的 `prefer` 并限制资格，若排除全部声明后端则失败关闭。集群路径根据提交主机视图选择的后端包装生成的作业脚本（不探测计算节点能力）；若主机会选择与锁不同的后端，`run --locked` 失败。静态规范文件检查遵循相同选择（issue #1649）：只检查有竞争的候选 —— 首个主机可用候选，或都不可用时的全部符合条件候选 —— 因此未使用回退的缺失或无效规范不会使运行失败。

实际选择的后端记录在检查点和报告中；切换后端（包括能力回退）会重新运行此前已完成的规则。

---

## Mamba 与 HPC 模块 {#mamba-and-hpc-modules}

`mamba` 后端使用与 `conda` 完全相同的 YAML 格式，求解更快（仅安装 conda 时回退到 conda）；`modules` 后端在规则 shell 命令前加载 HPC 环境模块（`Lmod`/Environment Modules）。两者的详细步骤见[环境管理教程](../tutorials/environment-management.md#mamba)；`modules = ["gcc/11.2.0", …]` 配置见其 [HPC 模块](../tutorials/environment-management.md#hpc-modules)部分。

`modules` 后端在规则 shell 的环境策略（`PATH`、`HOME`、`LANG`、`LC_*`、`OXO_FLOW_ENV_PASSTHROUGH` 和规则声明的 `envvars`）下进行主机验证：`env check` 和 `run` 预检/初始化在报告环境就绪前，通过主机模块系统按顺序加载每个声明模块（使用与规则包装器相同的初始化链）。拼写错误或缺失模块会失败关闭，错误中包含模块名称和原因；即使退出 0 也会捕获打印出的失败诊断；损坏的 `modulecmd`/`module` 包装器报告为已找到但损坏，而非未安装。环境中的 `MODULEPATH` 对规则 shell 隐藏，请在 `rules.envvars` 声明或通过 `OXO_FLOW_ENV_PASSTHROUGH` 传递。探测按规则环境 + 模块列表缓存，并受 `OXO_FLOW_MODULE_PROBE_TIMEOUT_SECS` 限制（默认 30 秒）。静态 `validate` 检查仍离线且与主机无关，没有模块系统的主机保持原有后端不可用诊断。

---

## 检查可用性 {#checking-availability}

```bash
# List all backends available on this system
oxo-flow env list

# Check all environments in a specific workflow
oxo-flow env check pipeline.oxoflow
```

`env check` 还通过主机模块系统解析声明的 HPC 模块名称，因此目标主机缺失模块会在运行前报告，而不是在第一条规则 shell 内才发现。它是静态检查：环境创建（求解器解析、下载以及 Anaconda 服务条款接受）只在运行期由首次 `run` 验证。

---

## 故障排除 {#troubleshooting}

| 问题 | 解决方案 |
|---|---|
| `conda: command not found` | 安装 Miniconda/Miniforge，确保 `conda` 在 `$PATH` 中 |
| 首次运行时 `CondaToSNonInteractiveError` / `Terms of Service have not been accepted` | 使用两条 `conda tos accept` 命令接受 Anaconda 服务条款（见[故障排除](troubleshooting.md#conda-environment-creation-fails-with-anaconda-terms-of-service-tos-error)），或安装 Miniforge3（默认使用 conda-forge，无 ToS 门禁） |
| Docker 权限被拒绝 | 将用户加入 `docker` 组，或使用 Singularity |
| Singularity 拉取失败 | 检查网络和 `OXO_REGISTRY_MIRRORS`；通过 `[cluster.singularity_sifs]` 或 `cluster submit --singularity-sif` 预置 SIF/映射 URI，或使用 `singularity pull` 预拉取 |
| venv 中 pip 安装失败 | 确保系统提供 `python3` 和 `pip` |

---

## 另请参阅 {#see-also}

- [环境管理教程](../tutorials/environment-management.md) —— 环境入门
- [环境系统参考](../reference/environment-system.md) —— 架构细节
