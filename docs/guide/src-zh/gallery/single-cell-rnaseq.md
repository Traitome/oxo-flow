# 09 — 单细胞 RNA-seq {#09-single-cell-rna-seq}







!!! info "中文翻译说明"
    本页由 coding agent 直接依据英文原文逐页翻译；命令、代码、路径和诊断标识符保持不变。如语义存在疑问，请以英文原文为准；欢迎提交术语或译文修正。

    [阅读英文原文](https://traitome.github.io/oxo-flow/latest/gallery/single-cell-rnaseq/)

使用基于液滴的单细胞 RNA 测序（scRNA-seq），将转录组分析扩展到单个细胞层面。此工作流演示了高通量流程，可处理每个样本中的数千个细胞，包括条形码解复用、定量和下游聚类。

!!! info "涵盖的概念"

    - 基于液滴的 scRNA-seq 处理（10x Genomics 风格）
    - 使用 CellRanger 进行资源密集型定量
    - 使用 Seurat 进行细胞聚类和可视化
    - 使用 RMarkdown 按样本生成报告
    - 混合环境：Docker（CellRanger）和 Conda（R）
    - 通过 `[[sample_groups]]` 进行 `{sample}` 队列展开（[通配符参考](../reference/wildcards.md)）

## 流程概览 {#pipeline-overview}

```mermaid
graph TD
    A[cellranger_count] --> B[clustering_analysis]
    B --> C[generate_sc_report]
```

**步骤：**

1. **定量** —— 使用 CellRanger 将 reads 比对到转录组，并统计 UMI / 条形码
2. **分析** —— 使用 Seurat 进行质量控制、标准化和细胞聚类
3. **报告** —— 生成交互式单细胞分析报告

## 工作流定义 {#workflow-definition}

```toml
# examples/gallery/09_single_cell_rnaseq.oxoflow
--8<-- "examples/gallery/09_single_cell_rnaseq.oxoflow"
```

## 科学背景 {#scientific-context}

### 为什么选择单细胞？ {#why-single-cell}

传统的“整体”（bulk）RNA-seq 测量的是数千个细胞的平均表达量，因而会掩盖生物学异质性。scRNA-seq 可以揭示：

- **细胞异质性** —— 识别稀有细胞类型和亚群
- **动态过程** —— 追踪细胞分化和状态转变
- **调控网络** —— 从细胞间的共表达关系推断基因调控关系

!!! note "辅助文件"
    此工作流引用了若干随画廊提供的辅助文件：`gallery/scripts/seurat_analysis.R`（质控、标准化、聚类、UMAP）、`gallery/templates/sc_report.Rmd`（报告模板），以及 `envs/` 下的 Conda 环境文件。请在 [examples/gallery/](https://github.com/Traitome/oxo-flow/tree/main/examples/gallery) 中与 `.oxoflow` 定义一起查看它们。

### 计算挑战 {#computational-challenges}

与整体 RNA-seq 相比，scRNA-seq 工作流的资源密集程度明显更高：

- **内存压力** —— 比对到大型转录组并统计 UMI 可能需要 64GB 以上的内存。
- **稀疏数据** —— 下游分析需要处理包含数百万条目（细胞 × 基因）的稀疏矩阵。
- **环境管理** —— 通常需要复杂地组合使用 R（Seurat）和 Python（Scanpy）工具。

## 运行工作流 {#running-the-workflow}

### 验证 {#validate}

```bash
$ oxo-flow validate examples/gallery/09_single_cell_rnaseq.oxoflow
✓ examples/gallery/09_single_cell_rnaseq.oxoflow — 3 rules, 2 dependencies
```

### 运行 {#run}

样本来自工作流文件中的 `[[sample_groups]]` 块（修改列表以匹配你的数据，或在 CLI 中传入 `--samples`）。CellRanger 要求 `raw/` 下提供标准的 10x 解复用 FASTQ，命名为 `{sample}_S1_L001_R1_001.fastq.gz` / `..._R2_001.fastq.gz`；CellRanger 命令中的 `--sample={sample}` 用于选择匹配的文件：

```bash
oxo-flow run examples/gallery/09_single_cell_rnaseq.oxoflow -j 2
```

## 延伸阅读 {#further-reading}

- [RNA-seq 定量](./rnaseq.md) —— 标准的整体 RNA-seq 流程
- [资源管理](../how-to/run-on-cluster.md) —— 如何在集群上处理内存密集型步骤
- [环境后端](../reference/environment-system.md) —— 同时使用 Docker 和 Conda
