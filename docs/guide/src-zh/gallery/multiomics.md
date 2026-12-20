# 08 — 多组学整合 {#08-multi-omics-integration}








!!! info "中文翻译说明"
    本页由 coding agent 直接依据英文原文逐页翻译；命令、代码、路径和诊断标识符保持不变。如语义存在疑问，请以英文原文为准；欢迎提交术语或译文修正。

    [阅读英文原文](https://traitome.github.io/oxo-flow/latest/gallery/multiomics/)

将全基因组测序（WGS）、RNA-seq 和亚硫酸氢盐测序（甲基化）数据整合到统一分析中。这是画廊中最复杂的 DAG 拓扑：三条独立处理分支在整合步骤汇合。

!!! info "涵盖的概念"

    - 具有三条独立数据分支的复杂分支 DAG 拓扑
    - 跨组学数据整合（WGS + RNA-seq + 甲基化）
    - 单条流水线中使用多种环境后端
    - 独立分支的扇入汇合
    - `{sample}` 通配符展开（[通配符参考](../reference/wildcards.md)）
    - 多组学整合与报告

## 流程概览 {#pipeline-overview}

```mermaid
graph TD
    subgraph WGS Branch
        A1[wgs_align] --> A2[wgs_call_variants]
    end
    subgraph RNA-seq Branch
        B1[rnaseq_align] --> B2[rnaseq_quantify]
    end
    subgraph Methylation Branch
        C1[bismark_align] --> C2[methylation_extract]
    end
    A2 --> D[integrate_omics]
    B2 --> D
    C2 --> D
    D --> E[generate_report]
```

**分支：**

1. **WGS 分支** —— 比对 → 变异检测（DNA 突变）
2. **RNA-seq 分支** —— 剪接感知比对 → 基因表达定量
3. **甲基化分支** —— 亚硫酸氢盐比对 → CpG 甲基化提取

**汇合：**

4. **整合** —— 按样本合并变异、表达和甲基化数据
5. **报告** —— 生成多组学汇总报告

## 工作流定义 {#workflow-definition}

```toml
# examples/gallery/08_multiomics_integration.oxoflow
--8<-- "examples/gallery/08_multiomics_integration.oxoflow"
```

## 科学背景 {#scientific-context}

### 为什么选择多组学？ {#why-multi-omics}

单组学分析提供的图景并不完整：

| 数据类型 | 信息 | 局限性 |
|-----------|-------------|------------|
| **WGS** | DNA 突变（SNV、indel） | 无法揭示功能影响 |
| **RNA-seq** | 基因表达水平 | 无法识别因果突变 |
| **甲基化** | 表观遗传调控 | 无法直接显示基因活性 |

整合这三个层次可以实现：

- **变异-表达相关性** —— 将突变与表达变化关联
- **表观遗传-表达耦合** —— 测试启动子甲基化是否使基因表达沉默
- **多层生物标志物发现** —— 组合信号以获得更强的临床预测能力

!!! note "此示例实际计算的内容"
    这里的三个分支生成原始数据层（变异、计数、甲基化调用）。`integrate_omics` 和 `generate_report` 步骤是结构性占位符 —— 它们记录文件来源证明并构建报告骨架，而不是计算相关性。生产工作流应将其替换为真实联合分析（例如 eQTL 风格关联检验、甲基化-表达耦合模型）。

### DAG 并行性 {#dag-parallelism}

三个分支（WGS、RNA-seq、甲基化）完全独立，并行执行。`-j` 控制可以同时*提交*多少条规则，但引擎的资源池按线程容量调度实际执行 —— 16 线程的比对规则不会使 CPU 超额订阅：

```bash
# The dry-run hint suggests -j from machine threads ÷ per-rule threads
# (e.g. 32-thread machine ÷ 16-thread align = -j 2).
# The resource pool queues any excess safely either way.
oxo-flow run examples/gallery/08_multiomics_integration.oxoflow -j 2
```

### 链特异性 {#strandedness}

RNA-seq 分支使用 `featureCounts -s 2`（反向链）定量，适用于 Illumina dUTP 风格的建库方案。请根据实际建库方案调整 —— 参见 [RNA-seq 定量中的链特异性](rnaseq.md#strandedness)。

## 运行工作流 {#running-the-workflow}

### 验证 {#validate}

```bash
$ oxo-flow validate examples/gallery/08_multiomics_integration.oxoflow
✓ examples/gallery/08_multiomics_integration.oxoflow — 8 rules, 7 dependencies
```

### 运行 {#run}

样本来自工作流文件中的 `[[sample_groups]]` 块（修改列表以匹配你的数据，或在 CLI 中传入 `--samples`）。每个样本在 `wgs/`、`rnaseq/` 和 `methyl/` 下都需要全部三对输入文件：

```bash
oxo-flow run examples/gallery/08_multiomics_integration.oxoflow -j 2
```

`-j 2` 允许引擎同时提交最多两条规则；资源池按线程容量调度其余规则。

### 资源摘要 {#resource-summary}

| 规则 | 线程数 | 内存 | 环境 | 分支 |
|------|---------|--------|-------------|--------|
| wgs_align | 16 | 32G | conda | WGS |
| wgs_call_variants | 8 | 16G | singularity | WGS |
| rnaseq_align | 16 | 32G | conda | RNA-seq |
| rnaseq_quantify | 4 | 8G | conda | RNA-seq |
| bismark_align | 8 | 32G | conda | 甲基化 |
| methylation_extract | 4 | 16G | conda | 甲基化 |
| integrate_omics | 4 | 16G | system | 整合 |
| generate_report | 4 | 8G | system | 报告 |

## 延伸阅读 {#further-reading}

- [DAG 引擎](../reference/dag-engine.md) —— oxo-flow 如何解析依赖并优化并行执行
- [环境系统](../reference/environment-system.md) —— 环境后端隔离的技术细节
