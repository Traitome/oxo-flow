# 05 — 环境管理 {#05-environment-management}







!!! info "中文翻译说明"
    本页由 coding agent 直接依据英文原文逐页翻译；命令、代码、路径和诊断标识符保持不变。如语义存在疑问，请以英文原文为准；欢迎提交术语或译文修正。

    [阅读英文原文](https://traitome.github.io/oxo-flow/latest/gallery/environment-mgmt/)

为不同流水线步骤使用不同的软件环境。在生物信息学中工具依赖经常冲突，因此这一点至关重要。

!!! info "涵盖的概念"

    - 逐规则环境声明
    - Conda 环境规范
    - Docker 容器执行
    - 依赖隔离模式
    - 混合环境工作流

## 工作流定义 {#workflow-definition}

```toml
# examples/gallery/05_conda_environments.oxoflow
--8<-- "examples/gallery/05_conda_environments.oxoflow"
```

## 关键概念 {#key-concepts}

### 逐规则环境隔离 {#per-rule-environment-isolation}

每条规则都可以声明自己隔离的软件环境。oxo-flow 支持八种环境后端：

| 后端 | 声明 | 适用场景 |
|---------|-------------|----------|
| **Conda** | `conda = "envs/tool.yaml"` | 精确锁定版本的工具专用环境 |
| **Mamba** | `mamba = "envs/tool.yaml"` | conda 的快速 C++ 实现，支持并行依赖求解 |
| **Pixi** | `pixi = "pixi.toml"` | 快速的 conda 替代方案，支持锁文件 |
| **Docker** | `docker = "image:tag"` | 基于容器的隔离，具有完全可复现性 |
| **Singularity** | `singularity = "docker://image:tag"` | 兼容 HPC 的容器（无需 root） |
| **Venv** | `venv = "path/to/venv"` | Python 虚拟环境 |
| **System** | *（无声明 —— 默认）* | 使用系统默认工具，不进行隔离 |
| **Modules** | `modules = "tool/1.0"` | HPC 环境模块（Lmod/Environment Modules） |

!!! note "现成的环境规范"

    画廊和顶层示例引用的每个 `envs/*.yaml` 都随
    [`examples/envs/`](https://github.com/Traitome/oxo-flow/tree/main/examples/envs)
    提供（18 份规范，均锁定版本）。将该目录复制到工作流旁边即可解析其环境声明；参见
    [`examples/README.md`](https://github.com/Traitome/oxo-flow/blob/main/examples/README.md)。

### 为什么采用逐规则环境？ {#why-per-rule-environments}

生物信息学工具经常存在依赖冲突：

- **FastQC** 需要 Java 11+
- **BWA-MEM2** 需要支持 AVX2 的 x86 CPU（SIMD 加速构建）
- **GATK** 需要 Java 17 和特定的 Spark 库
- **VEP** 需要 Perl 和自定义模块

逐规则环境隔离彻底消除了依赖冲突。每个步骤都在自己干净的环境中运行。

### 环境解析顺序 {#environment-resolution-order}

当规则指定环境时，oxo-flow 会：

1. **检测** 系统中是否有可用的后端
2. **创建** 环境（如果尚不存在）
3. **激活** 环境
4. **在** 环境内运行 shell 命令
5. 完成后**停用** 环境

完整的后端矩阵（conda、mamba、pixi、docker、singularity、venv、modules）及激活语义见[环境系统参考](../reference/environment-system.md)。

### 混合环境的 DAG {#dag-with-mixed-environments}

```mermaid
graph TD
    A["download_data<br/>(system)"] --> B["quality_check<br/>(conda)"]
    A --> C["align_sequences<br/>(docker)"]
    B --> D["analyze_results<br/>(conda)"]
    C --> D
    D --> E["venv_sanity<br/>(venv)"]
```

## 运行工作流 {#running-the-workflow}

### 验证 {#validate}

```bash
$ oxo-flow validate examples/gallery/05_conda_environments.oxoflow
✓ examples/gallery/05_conda_environments.oxoflow — 5 rules, 5 dependencies
```

### 检查可用环境 {#check-available-environments}

```bash
$ oxo-flow env list
oxo-flow v0.37.0 — Rust-native bioinformatics pipeline engine
Available environment backends:
  ✓ system
  ✓ mamba
  ✓ conda
  ✓ docker
  ✓ venv
```

只列出当前系统已安装的后端，因此不同机器的输出会有所不同。

## 接下来？ {#whats-next}

继续阅读 [RNA-seq 定量](rnaseq.md)，了解完整的转录组分析流程。
