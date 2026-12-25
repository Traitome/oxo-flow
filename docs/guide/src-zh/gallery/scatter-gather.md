# 04 — 分散-汇集 {#04-scatter-gather}

!!! info "中文翻译说明"
    本页由 coding agent 直接依据英文原文逐页翻译；命令、代码、路径和诊断标识符保持不变。如语义存在疑问，请以英文原文为准；欢迎提交术语或译文修正。

    [阅读英文原文](https://oxo-flow-docs.invalid/latest/gallery/scatter-gather/)

逐染色体并行检测变异，然后将逐染色体 GVCF 合并为单个文件。对于在大型数据集上并行化计算密集型步骤，这一模式至关重要。

!!! info "涵盖的概念"

    - 逐染色体变异检测（scatter）
    - 并行染色体处理
    - 使用 `gather` 规则合并结果
    - 配置驱动的参数化

## 工作流定义 {#workflow-definition}

```toml
# examples/gallery/04_scatter_gather.oxoflow
--8<-- "examples/gallery/04_scatter_gather.oxoflow"
```

## 关键概念 {#key-concepts}

### 分散-汇集模式 {#the-scatter-gather-pattern}

这是经典的并行计算模式：

1. **分散**：`haplotype_caller` 规则声明 `scatter` 键，设置 `variable = "chr"` 和 `values_from = "config.chromosomes"`。oxo-flow 为每条染色体展开一个作业，所有作业并行运行。
2. **处理**：每个分散作业运行限定在单条染色体上的 GATK HaplotypeCaller（`-L {chr}`），生成一个逐染色体 GVCF。
3. **汇集**：`gather_gvcf` 规则接收所有分散作业的输出作为 `{input}`，并使用 GATK GatherVcfs 合并。

分散变量（此处为 `{chr}`）**不是**通配符 —— 扇出来自 `scatter` 声明，而不是路径中的 `{...}`（区别见[通配符](../reference/wildcards.md)）。在每个分散作业内，变量会替换到 `input`、`output`、`shell`、`log`、`script` 和钩子字段（`pre_exec` / `on_success` / `on_failure`）—— 因此 `script = "scripts/call_{chr}.sh"` 这类逐染色体脚本调用会按实例解析。当模式是在单条规则内完成拆分 → 映射 → 合并时，请使用 [`transform` 运算符](../reference/workflow-format.md#transform-unified-scatter-gather-operator) —— 参见 [Transform 运算符](transform-operator.md) 画廊。

!!! info "Gather 路由是声明的，不是推断的"
    每条 scatter 规则都通过 `gather = "..."` 字段**显式指定其 gather 规则** —— 引擎按声明路由输出，从不猜测：

    ```toml
    [[rules]]
    name = "call_by_chr"
    scatter = { variable = "chr", values_from = "config.chromosomes",
                gather = "gather_variants" }   # my outputs → gather_variants

    [[rules]]
    name = "qc_by_sample"
    scatter = { variable = "sample", values_from = "config.samples",
                gather = "gather_qc" }          # my outputs → gather_qc
    ```

    这使复杂场景可靠：

    - **两个 scatter + 两个 gather** —— 每个 gather 只接收自己 scatter 的输出，不会交叉污染（已验证：2 个染色体输出 → gather_variants，3 个样本输出 → gather_qc）
    - **多个 scatter → 一个 gather** —— 在多个 scatter 规则中指定同一 gather 规则，它们的输出会累积
    - **保留显式 gather 输入** —— 在 gather 规则上声明的任何 `input` 都会与注入的输入一起保留
    - **独立规则不受影响** —— 非 scatter 规则并发运行，不会互相干扰

    注意，`oxo-flow graph` 展示*未展开的*模板 DAG（按值展开前的 scatter 规则），而 `oxo-flow dry-run` 展示完全展开的 DAG，包括所有逐染色体作业和 gather 边。

### 配置驱动的并行性 {#config-driven-parallelism}

分散所覆盖的染色体由配置变量控制：

```toml
[config]
chromosomes = ["chr1", "chr2", "chr3", "chr4", "chr5"]
```

修改此列表即可扩展并行规模，无需修改任何规则。

### Gather 规则如何工作 {#how-the-gather-rule-works}

Gather 规则没有自己的 `input` —— oxo-flow 自动将每个分散实例的输出连接到其 `{input}` 通配符。Shell 命令对它们进行迭代：

```bash
gatk GatherVcfs $(for f in {input}; do echo "-I $f "; done) -O {output[0]}
```

## 运行工作流 {#running-the-workflow}

### 实时运行的演示数据 {#demo-data-for-a-live-run}

工作流需要 `aligned/sample.bam` 以及 `config.reference` 中指定的参考序列。要在没有 GRCh38 的情况下复现下述实时运行验证，任何小型多染色体参考序列都可以 —— 分散值只是替换到 `-L {chr}` 的标签，因此 BAM 的 contig 名称必须与 `config.chromosomes` 匹配。最小测试数据：一个 FASTA，为每个分散值提供一个 `>chrN` 条目；`bwa index` + `samtools faidx` + `samtools dict`（GATK 要求 `.dict`）；使用任意 BWA 版本比对模拟 reads；再通过 `samtools sort` 生成 `aligned/sample.bam`。

### 验证 {#validate}

```bash
$ oxo-flow validate examples/gallery/04_scatter_gather.oxoflow
✓ examples/gallery/04_scatter_gather.oxoflow — 2 rules, 0 dependencies
```

### DAG 结构 {#dag-structure}

```mermaid
graph TD
    A1[haplotype_caller_chr1] --> G[gather_gvcf]
    A2[haplotype_caller_chr2] --> G
    A3[haplotype_caller_chr3] --> G
    A4[haplotype_caller_chr4] --> G
    A5[haplotype_caller_chr5] --> G
```

本图展示的是**展开后**的运行时 DAG（`oxo-flow graph --expanded`）：五个分块加一个汇集规则。模板图（`oxo-flow graph`）只有 `haplotype_caller` 和 `gather_gvcf` 两条规则且没有边 —— scatter 到 gather 的边只在逐染色体展开之后存在。

!!! note "实时运行验证结果"
    在模拟五染色体基因组上（每条 30 kb，每条染色体注入 4 个杂合 SNV，在 15 kb 目标窗口上生成 150 bp 双端 reads，覆盖度约 15x）：5 个分散的 HaplotypeCaller 作业并行运行，汇集的 GVCF 在全部 5 个 contig 上包含 584 条记录。注入的 20 个 SNV 中有 19 个被准确调用出相同的 ref/alt；唯一漏检（chr2:12317）的 alt 比例只有 20%（3/15 reads），低于 HaplotypeCaller 的杂合阈值 —— 这是测试数据伪影，不是缺陷。

## 适用场景 {#use-cases}

分散-汇集模式在生物信息学中广泛使用：

- **逐染色体变异检测** —— 按染色体分散，并行检测变异，合并 GVCF
- **并行 BLAST** —— 拆分查询序列，并行搜索，合并命中结果
- **大规模注释** —— 分区 VCF，分块注释，合并结果

## 接下来？ {#whats-next}

继续阅读[环境管理](environment-mgmt.md)，了解如何逐规则使用 conda、docker 和 singularity 环境。
