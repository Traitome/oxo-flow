# 16 — 使用 QIIME2 进行 16S 扩增子分析 {#16-16s-amplicon-analysis-with-qiime2}

!!! info "中文翻译说明"
    本页由 coding agent 直接依据英文原文逐页翻译；命令、代码、路径和诊断标识符保持不变。如语义存在疑问，请以英文原文为准；欢迎提交术语或译文修正。

    [阅读英文原文](https://oxo-flow-docs.invalid/latest/gallery/16s-qiime2/)

基于 QIIME2 标准 moving-pictures 主干的 16S rRNA 扩增子流水线：导入解复用 reads，使用 cutadapt 修剪低质量末端，使用 DADA2 去噪，进行分类，构建系统发育树，计算核心多样性指标，并导出特征表供 R/Python 下游分析。

!!! info "涵盖的概念"

    - QIIME2 构件（.qza）和可视化（.qzv）链
    - 带质量截断的双端 DADA2 去噪
    - 系统发育多样性指标（core-metrics-phylogenetic）
    - 将 QIIME2 构件导出为开放格式（BIOM/TSV）

## 流程概览 {#pipeline-overview}

```mermaid
graph TD
    A[import_reads] --> B[cutadapt_trim]
    B --> C[dada2_denoise]
    C --> D[feature_table_summary]
    C --> E[classify_taxonomy]
    C --> F[build_tree]
    C --> G[export_biom]
    C --> H[core_diversity]
    F --> H
```

**步骤：**

1. **import_reads** —— 将 Casava 解复用 FASTQ 导入 QIIME2 `SampleData[PairedEndSequencesWithQuality]` 构件
2. **cutadapt_trim** —— 修剪低质量 3' 末端（`quality_cutoff_3end`），丢弃短于 `min_length` 的 reads；质量截断本身由 DADA2 完成（`trunc_len_f`/`trunc_len_r`）
3. **dada2_denoise** —— 纠错去噪 → 特征表、代表序列、去噪统计
4. **feature_table_summary** —— 逐样本频率和深度汇总（需要 `metadata.tsv`）
5. **classify_taxonomy** —— 使用预训练分类器进行 Sklearn 分类（参见前提条件）
6. **build_tree** —— MAFFT 比对 + FastTree，为系统发育多样性准备输入
7. **core_diversity** —— 在配置的采样深度下计算 alpha/beta 多样性
8. **export_biom** —— 将特征表转换回 BIOM 和 TSV，供下游工具使用

## 工作流定义 {#workflow-definition}

```toml
# examples/gallery/16_16s_qiime2_amplicon.oxoflow
--8<-- "examples/gallery/16_16s_qiime2_amplicon.oxoflow"
```

## 关键设计决策 {#key-design-decisions}

### 采样深度 {#sampling-depth}

`core-metrics-phylogenetic` 要求稀释（`{config.sampling_depth}`，默认 1000），以使 alpha 多样性值在样本间可比较。降低深度前请检查 `table-summary.qzv` —— 低于深度的样本会从多样性分析中剔除（不会从特征表中剔除）。

如果**所有**样本都低于深度 —— 小型试验数据中常见情况，模板默认值 1000 超过每个样本的合并 reads 数 —— `core_diversity` 会硬失败：

```
The rarefied table contains no samples or features. Verify your table is
valid and that you provided a shallow enough sampling depth.
```

解决方法是降低 `sampling_depth`（CLI 覆盖 `sampling_depth=200`，或修改工作流文件中的值）。由于 oxo-flow 跟踪配置变化，重新运行只会使 `core_diversity` 及其依赖者失效 —— 其他所有规则都从检查点跳过。

### 分类器 {#taxonomy-classifier}

`{config.classifier}` 必须指向与目标区域匹配的预训练分类器（例如 V4 使用 `silva-138-99-515-806-nb-classifier.qza`）。QIIME2 不随附分类器；运行此规则前请下载或训练一个。

实时测试发现两个来之不易的坑：

- **scikit-learn 版本门槛。** 当分类器构件训练所用 scikit-learn 版本与 QIIME2 环境中的版本不同时，`classify-sklearn` 会硬失败：

  ```
  ValueError: The scikit-learn version (1.2.0) used to generate this
  artifact does not match the current version of scikit-learn installed
  (1.4.2). Please retrain your classifier for your current deployment ...
  ```

  从 `data.qiime2.org/<release>/common/` 下载的版本匹配文件只包含参考序列和分类信息（例如 `silva-138-99-seqs-515-806.qza` + `silva-138-99-tax-515-806.qza`），**不包含**预训练分类器 —— 历史上的预训练 `.qza` 文件早于 2024.10。请在自己的环境中训练兼容分类器（单线程，515-806 SILVA 子集约需 40–60 分钟）：

  ```bash
  qiime feature-classifier fit-classifier-naive-bayes \
    --i-reference-reads silva-138-99-seqs-515-806.qza \
    --i-reference-taxonomy silva-138-99-tax-515-806.qza \
    --o-classifier silva-515-806-nb-classifier.qza
  ```

- **空默认值导致不透明失败。** `classifier = ""` 是工作流默认值；未设置时，`classify_taxonomy` 会以 `--i-classifier option requires an argument` 加完整用法转储失败 —— 错误从不提及 `config.classifier`。请始终在命令行传入 `classifier=/path/to/classifier.qza`，或跳过该规则（对其他规则使用 `oxo-flow run -t`）。

### 去噪参数 {#denoising-parameters}

`trunc_len_f`/`trunc_len_r`（默认 250）必须根据 reads 质量分布选择 —— 检查 `trimmed-demux.qza` 的交互式质量图，在中位质量降至约 Q30 以下的位置截断。在干净的 250 bp 模拟 reads（约 Q37→Q30 衰减）上，250 截断通过约 100% 的 reads，合并约 97%；对于仍携带 **IUPAC 歧义码** 的 reads（来自 515F/806R 等简并引物的 Y/S/M），DADA2 过滤掉约 100% 的 reads，所有下游多样性步骤均崩溃。导入前将简并引物解析为具体 ACGT 碱基（或使用 cutadapt `--p-front-f/--p-front-r` 修剪引物）。

### 元数据格式 {#metadata-format}

`metadata.tsv` 由 QIIME2 在加载时验证。示例依赖两条规则：

- 第一列必须是 `sample-id`（或 `#SampleID`），并且 FASTQ 中的每个样本都必须出现。
- 可选的 `#q2:types` 指令行必须位于**表头行正下方** —— 放在第一行（或省略表头）会失败，并报 `Found directive '#q2:types' while searching for header. Directives may only appear immediately after the header.`

## 运行 {#running-it}

```bash
# The workflow expects `qiime` on PATH — activate your QIIME2 conda env first:
conda activate qiime2-amplicon-2024.10
oxo-flow run examples/gallery/16_16s_qiime2_amplicon.oxoflow \
    classifier=/path/to/silva-515-806-nb-classifier.qza
```

环境名 `qiime2-amplicon-2024.10` 是 QIIME2 的默认命名；任何提供 `qiime` 的环境都可以（示例在名为 `qiime2-amplicon`、q2cli 2024.10.1 的环境中实时测试）。八条规则中有七条不依赖分类器：只有 `classify_taxonomy` 需要它；运行会在报告成功前验证输出（10 个文件共 53 MB 构件）。

!!! note "实时运行验证结果"
    在模拟的 12 样本 moving-pictures 风格数据集上（4 个身体部位，每样本 8,000 对 250 bp reads，约 10 个 V4 变体，丰度随身体部位变化）：DADA2 过滤通过约 100% 的 reads，合并约 97%，生成 12 × 10 特征表；在采样深度 1000 下，core-metrics-phylogenetic 生成全部 17 个预期构件/可视化（Shannon 2.33–2.68，肠道样本在未加权 UniFrac PCoA 中与手掌/舌样本分离）。
