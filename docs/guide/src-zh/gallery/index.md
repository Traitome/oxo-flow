# 工作流画廊 {#workflow-gallery}

!!! info "中文翻译说明"
    本页由 coding agent 直接依据英文原文逐页翻译；命令、代码、路径和诊断标识符保持不变。如语义存在疑问，请以英文原文为准；欢迎提交术语或译文修正。

    [阅读英文原文](https://oxo-flow-docs.invalid/latest/gallery/)

工作流画廊是一组精心策划、经过验证的完整示例工作流，从基础概念逐步深入到参考规模的生物信息学流水线。画廊中的每个工作流都通过 `oxo-flow validate`，并展示真实的 CLI 输出。

使用画廊逐步学习 oxo-flow —— 每个示例都建立在前一个示例的概念之上。

对于更大型的参考工作流 —— 流行 nf-core 与 Snakemake 流水线的移植、原创设计和社区提交 —— 请参阅 **[oxo-flow-community 目录](https://oxo-flow-community.github.io/)**。

---

## 学习路径 {#learning-path}

| # | 工作流 | 复杂度 | 涉及概念 |
|---|----------|-----------|------------------|
| 01 | [Hello World](hello-world.md) | ⭐ | 最小规则、shell 命令、输出文件 |
| 02 | [文件流水线](file-pipeline.md) | ⭐⭐ | 多规则 DAG、输入/输出链、配置变量 |
| 03 | [并行样本](parallel-samples.md) | ⭐⭐ | 通配符展开、扇出/扇入、资源声明 |
| 04 | [分散-汇集](scatter-gather.md) | ⭐⭐⭐ | 数据分区、并行分块处理、结果合并 |
| 05 | [环境管理](environment-mgmt.md) | ⭐⭐⭐ | 逐规则 conda、docker 和 singularity 环境 |
| 06 | [RNA-seq 定量](rnaseq.md) | ⭐⭐⭐⭐ | 完整转录组流水线、STAR、featureCounts、MultiQC |
| 07 | [WGS 生殖系检测](wgs-germline.md) | ⭐⭐⭐⭐⭐ | GATK 最佳实践、BQSR、HaplotypeCaller、VEP 注释 |
| 08 | [多组学整合](multiomics.md) | ⭐⭐⭐⭐⭐ | WGS + RNA-seq + 甲基化、分支 DAG、跨组学整合 |
| 09 | [单细胞 RNA-seq](single-cell-rnaseq.md) | ⭐⭐⭐⭐ | 液滴 scRNA-seq、10x Genomics、CellRanger、Seurat |
| 10 | [Transform 运算符](transform-operator.md) | ⭐⭐⭐ | 统一拆分 → 映射 → 合并，单规则分散-汇集 |
| 11 | [条件执行](conditional-workflow.md) | ⭐⭐⭐ | `when` 条件、WGS/WES 模式切换、配置控制分支 |
| 12 | [队列分析](cohort-analysis.md) | ⭐⭐⭐⭐ | 多组样本、队列级联合基因分型、质控聚合、逐规则环境 |
| 13 | [生殖系变异检测](simple-variant-calling.md) | ⭐⭐⭐⭐ | 逐样本 GATK 链：FastQC/fastp → BWA-MEM2 → BQSR → HaplotypeCaller |
| 14 | [配对实验-对照](paired-experiment-control.md) | ⭐⭐⭐⭐⭐ | 单对体细胞检测：Mutect2、FilterMutectCalls、VEP、报告 |
| 15 | [配对实验-对照（多对）](paired-experiment-control-pairs.md) | ⭐⭐⭐⭐⭐ | 由 `[[pairs]]` 驱动的 14 号可扩展版本 |
| 16 | [16S 扩增子（QIIME2）](16s-qiime2.md) | ⭐⭐⭐⭐ | QIIME2 构件链、DADA2 去噪、系统发育多样性 |
| 17 | [带类型生殖系变异检测](typed-variant-calling.md) | ⭐⭐⭐⭐ | BioType 契约：每条跨边界边上的 `[types.*]` / `[rules.types]` |

---

## 快速开始 {#quick-start}

画廊中的每个工作流都可以使用 oxo-flow CLI 进行验证、检查和试运行：

```bash
# Validate a workflow
oxo-flow validate examples/gallery/01_hello_world.oxoflow

# Preview the execution plan
oxo-flow dry-run examples/gallery/02_file_pipeline.oxoflow

# Visualize the DAG
oxo-flow graph examples/gallery/06_rnaseq_quantification.oxoflow

# Lint for best practices
oxo-flow lint examples/gallery/07_wgs_germline.oxoflow
```

!!! note "`graph` 显示模板 DAG，`dry-run` 显示展开 DAG"
    `oxo-flow graph` 展示工作流在通配符/样本/scatter 展开**之前**的结构 —— 用于检查规则级结构。`oxo-flow dry-run` 展示完全展开的 DAG，包括所有逐样本/逐染色体作业实例及具体依赖。对于包含 `[[sample_groups]]`、`scatter` 或 `expand_inputs` 的画廊工作流，两种视图会有所不同。

---

## 阅读示例输出 {#reading-the-example-output}

- **输入数据和环境。** 示例中的 `/data/references/...` 和 `raw/` 等路径是占位符；请替换为你自己的数据。`validate` 会对缺失输入发出警告，但仍以 0 退出；`dry-run` 会渲染计划，但在准备好真实数据前拒绝缺失的必需源输入（非零退出，不提供建议运行命令）—— 输入缺失的可选规则被归类为跳过，而不是缺失。`examples/envs/*.yaml` 环境规范随 [`examples/envs/`](https://github.com/Traitome/oxo-flow/tree/main/examples/envs) 提供。
- **阅读 `validate` 输出。** 关键在于 `✓` 那一行 —— `validate` 以 0 退出，工作流结构正确。在准备好数据前，关于缺失 `raw/` 文件或输出目录的警告属于预期行为。
- **画廊文件是带注释的教学示例。** 每个 `examples/gallery/*.oxoflow` 文件都将 `[workflow]` 放在首位并带有解释性注释，因此有意不处于规范的 `oxo-flow format` 形式：`oxo-flow format --check` 会按发布状态报告它需要格式化，就地运行 `format` 会丢弃注释。使用 `oxo-flow format <file> -o canonical.oxoflow` 可在不触碰示例的情况下生成规范副本（见 [`format`](../commands/format.md#check-formatting-in-ci)）。

## 技能进阶 {#skill-progression}

### 初学者（工作流 01–02） {#beginner-workflows-0102}
学习基本构建块：规则、shell 命令、输入、输出，以及 oxo-flow 如何从文件路径自动解析依赖。

### 中级（工作流 03–05） {#intermediate-workflows-0305}
掌握多样本处理通配符、分散-汇集并行模式，以及使用 conda、docker 和 singularity 的逐规则环境隔离。

### 高级（工作流 06–10） {#advanced-workflows-0610}
构建参考规模生物信息学流水线，涵盖 RNA-seq、全基因组测序、多组学整合和单细胞分析，使用检查点驱动的报告和复杂 DAG 拓扑，并掌握用于分散-汇集并行的统一 `transform` 运算符。

### 应用模式（工作流 11–17） {#applied-patterns-workflows-1117}
真实研究设计的参考流水线：条件控制分支、具有队列级联合基因分型的群体队列、逐样本生殖系检测、配对肿瘤/对照体细胞检测（单对和 `[[pairs]]` 扩展）、使用 QIIME2 的 16S 扩增子分析，以及在预检阶段检查生物学契约的带类型流水线。

---

## 所有工作流均经过测试 {#all-workflows-are-tested}

画廊中的每个工作流都作为 oxo-flow 持续集成流水线的一部分进行验证。每页展示的验证输出都是真实 CLI 输出 —— 并非模拟。

```
$ oxo-flow validate examples/gallery/01_hello_world.oxoflow
✓ examples/gallery/01_hello_world.oxoflow — 1 rule, 0 dependencies

$ oxo-flow validate examples/gallery/08_multiomics_integration.oxoflow
✓ examples/gallery/08_multiomics_integration.oxoflow — 8 rules, 7 dependencies
```

!!! note "验证与实时执行"
    CI 对每个画廊工作流进行*验证*（解析、DAG 构建、lint）。越来越多的子集还会使用真实/模拟数据**实时执行**，并记录结果 —— 参见各页的“实时运行验证”说明（例如 [16S 扩增子](16s-qiime2.md)、[WGS 生殖系检测](wgs-germline.md)、[分散-汇集](scatter-gather.md)）。凡实时运行暴露依赖环境或数据的注意事项（sklearn 分类器版本门槛、VQSR 方差要求、元数据格式规则），相应页面都会记录确切错误和补救方法，以便自行诊断同样的问题。
