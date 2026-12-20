# 简介 {#introduction}







!!! info "中文翻译说明"
    本页由 coding agent 直接依据英文原文逐页翻译；命令、代码、路径和诊断标识符保持不变。如语义存在疑问，请以英文原文为准；欢迎提交术语或译文修正。

    [阅读英文原文](https://traitome.github.io/oxo-flow/latest/index/)

**oxo-flow** 是面向可验证、AI 原生科学的 Rust 原生生物信息学流水线引擎。它将声明式 TOML 工作流编译为静态 DAG，自动管理软件环境并并行运行任务——这一切都由单个快速二进制完成，引擎本身不需要 Python 或 JVM 运行时。生物信息学工具、容器和环境管理器仍是明确的外部依赖。

```bash
# Define your workflow in TOML
cat pipeline.oxoflow

# Execute it
oxo-flow run pipeline.oxoflow -j 8
```

```
oxo-flow v0.37.0 — Rust-native bioinformatics pipeline engine
DAG: 5 rules in dependency order
  1. fastqc
  2. trim_reads
  3. bwa_align
  4. sort_bam
  5. call_variants
  Running: fastqc
  ✓ fastqc (3.2s)
  ⋮
Done: 5 succeeded, 0 skipped, 0 failed
✓ 9 output files verified (3.4GB total)
```

---

!!! tip "社区目录"
    寻找可直接运行的工作流？社区维护了一个经过精选和评分的目录 **[oxo-flow-community](https://oxo-flow-community.github.io/)**，其中包括已验证的流行 nf-core 与 Snakemake 流水线移植、原创工作流和社区投稿。

---

## oxo-flow 是什么？ {#what-is-oxo-flow}

oxo-flow 是完全以 Rust 从零构建的高性能工作流引擎，面向生物信息学和临床基因组学。你可以用简洁的 TOML 格式（`.oxoflow` 文件）定义流水线；oxo-flow 负责依赖解析、环境激活、并行执行和报告生成，同时兼具 Rust 的内存安全与零解释器开销。

### 核心能力 {#core-capabilities}

| 能力 | 说明 |
|---|---|
| **DAG 引擎** | 自动解析依赖、拓扑排序、环检测，以及独立规则的并行执行 |
| **AI 助手与科学家团队** | 经引擎验证的流水线生成与改进、领域诊断模式、实验性修复建议，以及多智能体审阅配置 |
| **磁盘压力与临时文件安全** | 多阶段运行时磁盘压力防护（正常 → 回收 → 暂缓 → 中止）与级联回收，加上全局 `tmp_dir` 临时空间隔离 |
| **加密溯源** | 使用 `--provenance` 时，运行检查点在本地和集群执行路径上记录 SHA-256 输出校验和，以及配置指纹和受保护数据树审计（`protected_data_trees`）；记录的校验和优先，脆弱的文件时间戳（`mtime`）降级为有界的回退依据 |
| **环境管理** | 对 8 种后端提供一等支持：conda、mamba、pixi、docker、singularity、venv、system、HPC 模块——按规则选择 |
| **报告** | 根据检查点数据生成结构化 HTML、JSON、Markdown 和 PDF 报告——执行事实、失败诊断和文件校验和 |
| **Web API** | 内置 REST API（基于 axum），用于远程构建、验证和监控工作流 |
| **VS Code 扩展** | `.oxoflow` 的官方 `traitome.oxo-flow` IDE——提供模式驱动补全、后台诊断、规范化格式化，以及一键运行 / dry-run / 图 / 状态 / 清理 / 恢复 / AI 生成（发布于 [Open VSX](https://open-vsx.org/extension/traitome/oxo-flow) 和 [VS Code Marketplace](https://marketplace.visualstudio.com/items?itemName=traitome.oxo-flow)，并随每个发行版附带 VSIX） |
| **容器打包** | 将工作流与环境文件及容器引用打包（`publish` / `pull`）以便移植执行；构建和验证镜像本身仍由外部完成 |
| **集群后端** | 向 SLURM、PBS、SGE、LSF、Kubernetes、AWS Batch、GCP Batch 和腾讯 Batch 集群提交任务，并采用资源感知调度；`run --profile` 在任务结束时把终态判决折入检查点，重启时重新排队被中断的规则，`cluster status --json` / `cluster logs` 将调度器 ID 映射回规则实例，`[engine] dispatch_order = "sample"` 按样本排列同优先级任务，使一个样本的各阶段相邻运行（优先级老化仍适用） |
| **通配符展开** | 从输入或配置自动展开的 `{sample}`、`{chr}` 模式 |

---

## 设计原则 {#design-principles}

oxo-flow 从根本上重新思考生物信息学工作流编排：

1. **DAG 是纯声明式数据，而非命令式代码**——`.oxoflow` TOML 在任何计算开始前经过严格验证（解析时执行已知键白名单，并对照随附 JSON Schema 进行漂移门禁），消除解析时的运行时副作用和任意代码执行。
2. **加密确定性优先于文件时间戳**——变更检测在 `--provenance` 下记录 SHA-256 输出校验和，并采用内容寻址环境哈希；记录的校验和优先，以可靠的校验和取代脆弱的、沿用 40 年的 `mtime` 启发式作为新鲜度信号。校验和证明的是声明状态，而非生物学等价性或逐位等价性。
3. **物理资源边界作为一等约束**——内置多阶段运行时磁盘压力防护和临时卷隔离（`tmp_dir`），防止长时间运行的流水线发生灾难性磁盘耗尽。
4. **环境隔离**——8 种按规则选择的后端（conda、mamba、pixi、docker、singularity、venv、system、HPC 模块）减少工具版本冲突；这不是完整的主机或租户边界。
5. **Rust 原生的编译性能与安全**——编译为原生二进制，不嵌入 Python 或 JVM 运行时，核心与 AI crate 使用 `#![forbid(unsafe_code)]`（CLI 和 Web crate 拒绝 unsafe，仅少量经审计、带 SAFETY 注解的平台绑定除外），并使用原生 Tokio 并发；生物信息学工具、容器和环境管理器仍是明确的外部依赖。不宣称绝对启动/内存数字——基准及其局限见仓库的 `benches/` 测试套件。
6. **AI 作为架构中的一等成员**——建立在确定性引擎 API、结构化 `{code, message, detail, suggestion}` 错误契约、统一验证反馈循环和 31 个领域诊断模式之上。生成输出经引擎验证；诊断由模型撰写且仅供参考；修复仍属实验性。

---

## 为什么 AI 时代需要新引擎？ {#why-a-new-engine-for-the-ai-era}

主流工作流引擎是为人工编写代码设计的。Snakemake 嵌入任意 Python，Nextflow 通过 Groovy channel 运算符传递数据——对人类来说表达力很强，但两者的 DAG 都是脚本在运行时计算的结果，因此完整验证意味着执行脚本本身。oxo-flow 则将整个工作流声明为经 Schema 验证的 TOML 数据，并先编译出静态 DAG：这正是 LLM 可以生成、Schema 可以拒绝、引擎可以在消耗任何 CPU 时间之前验证的形态。机器契约由此成为可能——包括稳定的 `E`/`W`/`SCI-*`/`TYPE-*` 诊断码、每个门禁均可使用 `--json`，以及 AI 生成的流水线必须先通过引擎自身的 validate/dry-run 门禁才能运行。

这里也坦诚说明取舍：动态 DSL 在自由形式的程序化逻辑方面仍无可匹敌，生态引力（nf-core 模块、社区 Snakemake 规则）也真实存在。oxo-flow 的赌注在于面向队列规模生产运行的可验证性，并通过 `oxo-flow import` 承接既有 Nextflow/Snakemake 工作（确定性子集，不支持的构造会硬错误；覆盖度仅为原型级——参见 [LIMITATIONS](https://github.com/Traitome/oxo-flow/blob/main/LIMITATIONS.md)）。

这一赌注背后的研究计划围绕四项设计假设展开——**BioTypes**（DAG 边上的生物学类型契约，通过 `TYPE-*` 诊断静态检查，提供修复提示，并在可机械化转换时合成强制转换命令）、**自治自愈运行时**（31 个诊断模式、`SCI-*` 科学预检、受安全门禁约束的 `--ai-recover` 修复建议，以及带种子故障的 `report --ai` 解释基准）、**通用生态转译器**（Nextflow/Snakemake 导入：确定性子集、硬错误、原型级覆盖）和**加密溯源**（SHA-256 输出校验和、配置指纹、受保护数据审计）。每项均锚定已交付功能，并在[愿景](vision.md)页面和 [ROADMAP 第 12 阶段](https://github.com/Traitome/oxo-flow/blob/main/ROADMAP.md)中带有明确成熟度标签。这些假设均非已确立的科学结论——标签区分的是已交付内容与仍需证据的内容。

!!! note "已在 CI 之外经受检验"
    集群路径除 CI 外还由实际生产 Slurm 部署检验。针对那里观察到的故障模式所做的工程修复会随回归测试一起合入 `main`；这是运行证据，而非受控基准。

!!! warning "成熟度与证据"
    本页没有任何内容属于同行评议证据。生成经引擎验证；诊断由模型撰写且仅供参考；修复属实验性；溯源记录声明输出的校验和以及配置和环境指纹——并非跨架构逐位复现。各能力的成熟度标签和退出标准见[愿景](vision.md)页面和 [ROADMAP 第 12 阶段](https://github.com/Traitome/oxo-flow/blob/main/ROADMAP.md)。

---

## 适用人群 {#who-is-this-for}

**生物信息学家**——构建和维护分析流水线的人。oxo-flow 提供快速工作流引擎、清晰的错误消息、显式的可复现性控制，且引擎本身不依赖 Python 或 JVM 运行时。

**研究实验室和核心设施**——运行基因组学工作流：报告系统记录执行证据（引擎版本、工作流校验和、检查点溯源），容器/环境引用使软件栈明确且可移植。

**研究者**——需要可复现科学的人。引擎记录执行证据并支持固定环境，但获得相同的生物学结果仍需要受控输入、参考、软件、命令、硬件和外部服务。

**核心设施人员**——管理多样本、多检测工作负载：DAG 引擎和集群后端自动处理并行和资源调度。

---

## 如何使用本指南 {#how-to-use-this-guide}

本指南遵循 [Diátaxis](https://diataxis.fr/) 框架，分为四个部分：

### 如果您是 oxo-flow 新手 {#if-you-are-new-to-oxo-flow}

请按顺序学习**教程**：

1. [安装](./tutorials/installation.md)——安装二进制
2. [快速开始](./tutorials/quickstart.md)——5 分钟运行首个工作流
3. [你的第一个工作流](./tutorials/first-workflow.md)——从零构建流水线
4. [编写自定义脚本](./tutorials/custom-scripts.md)——嵌入 Python、R 和 Bash 脚本
5. [变异检测流水线](./tutorials/variant-calling.md)——完整 NGS 分析
6. [环境管理](./tutorials/environment-management.md)——conda、mamba、pixi、docker、singularity、venv、system、HPC 模块

### 如果您想通过示例学习 {#if-you-want-to-learn-by-example}

探索**[工作流示例库](./gallery/index.md)**——17 个精选工作流，从 hello-world 到多组学整合和应用研究设计，每个均附验证输出、DAG 可视化和科学背景：

1. [Hello World](./gallery/hello-world.md) ⭐——最简规则结构
2. [文件流水线](./gallery/file-pipeline.md) ⭐⭐——多规则依赖
3. [并行样本](./gallery/parallel-samples.md) ⭐⭐——通配符展开
4. [Scatter-Gather](./gallery/scatter-gather.md) ⭐⭐⭐——并行分块处理
5. [环境管理](./gallery/environment-mgmt.md) ⭐⭐⭐——按规则隔离
6. [RNA-seq 定量](./gallery/rnaseq.md) ⭐⭐⭐⭐——转录组流水线
7. [WGS 生殖系变异检测](./gallery/wgs-germline.md) ⭐⭐⭐⭐⭐——GATK 最佳实践
8. [多组学整合](./gallery/multiomics.md) ⭐⭐⭐⭐⭐——WGS + RNA-seq + 甲基化
9. [单细胞 RNA-seq](./gallery/single-cell-rnaseq.md) ⭐⭐⭐⭐——scRNA-seq 分析
10. [Transform 运算符](./gallery/transform-operator.md) ⭐⭐⭐——统一 scatter-gather
11. [条件执行](./gallery/conditional-workflow.md) ⭐⭐⭐——由 `when` 门控的 WGS/WES 分支
12. [队列分析](./gallery/cohort-analysis.md) ⭐⭐⭐⭐——多组队列和 QC 聚合
13. [生殖系变异检测](./gallery/simple-variant-calling.md) ⭐⭐⭐⭐——逐样本 GATK 链
14. [配对实验-对照](./gallery/paired-experiment-control.md) ⭐⭐⭐⭐⭐——单对样本体细胞变异检测
15. [配对实验-对照（样本对）](./gallery/paired-experiment-control-pairs.md) ⭐⭐⭐⭐⭐——由 `[[pairs]]` 扩展的体细胞变异检测
16. [16S 扩增子（QIIME2）](./gallery/16s-qiime2.md) ⭐⭐⭐⭐——扩增子去噪和多样性
17. [类型化变异检测](./gallery/typed-variant-calling.md) ⭐⭐⭐⭐——每个交叉边上的 `[types.*]` 契约

### 如果您需要完成特定任务 {#if-you-need-to-accomplish-a-specific-task}

跳转至**操作指南**：

- [创建工作流](./how-to/create-workflow.md)
- [使用环境](./how-to/use-environments.md)
- [在集群上运行](./how-to/run-on-cluster.md)
- [生成报告](./how-to/generate-reports.md)

### 如果您需要精确语法和选项 {#if-you-need-exact-syntax-and-options}

参阅**命令参考**，了解全部 41 个 CLI 子命令的用法、选项和示例；或参阅 [VS Code 扩展](./reference/vscode-extension.md) 参考，了解官方编辑器集成。

### 如果您需要完整技术细节 {#if-you-want-the-full-technical-details}

参阅**架构与设计**，深入了解 DAG 引擎、环境系统、`.oxoflow` 格式规范和 Web API。

---

## 快速示例 {#quick-example}

下面是一个完整工作流，对双端读段比对并排序输出：

```toml
# align.oxoflow
[workflow]
name = "align-and-sort"
version = "1.0.0"
sample_pattern = "{sample}_R1.fastq.gz"

[config]
reference = "/data/ref/hg38.fa"

[defaults]
threads = 4
memory = "8G"

[[rules]]
name = "bwa_align"
input = ["{sample}_R1.fastq.gz", "{sample}_R2.fastq.gz"]
output = ["aligned/{sample}.bam"]
environment = { docker = "quay.io/biocontainers/bwa:0.7.19--h577a1d6_1" }
shell = "bwa mem -t {threads} {config.reference} {input} | samtools sort -o {output}"

[rules.resources]
threads = 16
memory = "32G"

[[rules]]
name = "index_bam"
input = ["aligned/{sample}.bam"]
output = ["aligned/{sample}.bam.bai"]
environment = { conda = "envs/samtools.yaml" }
shell = "samtools index {input}"
```

`{sample}` 是通配符：`sample_pattern` 告诉 oxo-flow 从匹配的读段文件中发现样本（`S1_R1.fastq.gz`、`S2_R1.fastq.gz`……每个样本生成一个 `bwa_align` 任务）。其他展开来源见[通配符](./reference/wildcards.md)。

运行它：

```bash
# Validate the workflow
oxo-flow validate align.oxoflow

# Preview the execution plan
oxo-flow dry-run align.oxoflow

# Execute (dry-run prints a suggested -j; the resource pool also
# schedules by thread capacity, so jobs queue instead of oversubscribing)
oxo-flow run align.oxoflow -j 1

# Visualize the DAG (write the dot description, then render it)
oxo-flow graph -f dot -o dag.dot align.oxoflow
dot -Tpng -o dag.png dag.dot
```

!!! note "stdout 面向机器，stderr 面向人"
    进度、警告和日志行写入 **stderr**；**stdout** 专供机器可读输出——`--json`、`graph --format dot` 以及所有 `--format`/`-o` 交付物。因此上面的 `graph` 示例通过 `-o`（或重定向 stdout）将 DOT 写入文件，而非与运行日志混合。

---

## 关键概念 {#key-concepts}

如果您不熟悉流水线引擎，以下是 oxo-flow 使用的三个核心概念：

### 工作流 {#workflow}
**工作流**是整条流水线的定义（通常为 `.oxoflow` 文件），包含规则集合、配置设置和软件需求。

### 规则 {#rule}
**规则**是单个处理步骤，定义：

- **输入**：运行所需文件（如原始读段）。
- **输出**：步骤产生的文件（如比对后的 BAM）。
- **命令**：实际执行的 shell 命令（如 `bwa mem`）。
- **环境**：所需软件工具（如特定 Conda 环境）。

### DAG（有向无环图） {#dag-directed-acyclic-graph}
**DAG** 是工作流的数学表示，是一张展示规则如何通过输入和输出连接的“地图”。oxo-flow 自动构建此图，确定哪些规则可以并行运行、哪些必须等待其他规则完成。

---

## 项目状态 {#project-status}

oxo-flow 正在积极开发中。当前发行版（`v0.37.0`）包含完整核心引擎、CLI 和 Web API。发行历史见[更新日志](./development/changelog.md)；如需参与，请参阅[贡献指南](./development/contributing.md)。

---

## 如何引用 {#how-to-cite}

如在学术研究中使用 oxo-flow，请引用：

> **Shixiang Wang**, *oxo-flow: compiled, memory-safe bioinformatics workflow orchestration*, bioRxiv, 2026, [https://doi.org/10.64898/2026.06.11.731578](https://doi.org/10.64898/2026.06.11.731578)
>
> Jia Ding, Yun Peng, Ruochen Wei, Boquan Wang, Jian-Guo Zhou, **Shixiang Wang**, *BLIT: an R package for seamless integration of command-line bioinformatics tool universe*, Bioinformatics Advances, Volume 6, Issue 1, 2026, vbag088, [https://doi.org/10.1093/bioadv/vbag088](https://doi.org/10.1093/bioadv/vbag088)

## 加入社区 {#join-the-community}

核心、AI、CLI 和桌面组件采用 Apache-2.0 许可；Web crate 使用单独的学术/商业许可。欢迎错误报告、功能请求和贡献。各 crate 的权威条款见仓库许可表。

| 如何贡献 | 链接 |
|---|---|
| 报告错误 | [错误报告](https://github.com/Traitome/oxo-flow/issues/new) |
| 请求功能 | [功能请求](https://github.com/Traitome/oxo-flow/issues/new) |
| 贡献代码 | [贡献指南](./development/contributing.md) |

> **试用、打破它，并告诉我们发生了什么。** 即使只是简短说明哪些地方有效——或无效——也能帮助所有人改进 oxo-flow。
