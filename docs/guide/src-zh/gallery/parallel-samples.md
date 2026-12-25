# 03 — 并行样本 {#03-parallel-samples}

!!! info "中文翻译说明"
    本页由 coding agent 直接依据英文原文逐页翻译；命令、代码、路径和诊断标识符保持不变。如语义存在疑问，请以英文原文为准；欢迎提交术语或译文修正。

    [阅读英文原文](https://oxo-flow-docs.invalid/latest/gallery/parallel-samples/)

使用通配符展开并行处理多个样本。这一模式是生物信息学的基础 —— 一份工作流定义即可处理任意数量的样本。

!!! info "涵盖的概念"

    - `{sample}` 通配符展开
    - 扇出 / 扇入模式
    - 逐规则资源声明（线程数、内存）
    - 通过 `[defaults]` 设置默认资源

## 工作流定义 {#workflow-definition}

```toml
# examples/gallery/03_parallel_samples.oxoflow
--8<-- "examples/gallery/03_parallel_samples.oxoflow"
```

## 关键概念 {#key-concepts}

### 通配符展开 {#wildcard-expansion}

文件路径中的 `{sample}` 模式是通配符。oxo-flow 遇到通配符时，会基于以下来源将规则展开为具体实例：

1. **输入文件发现** —— 扫描文件系统，查找与模式匹配的文件
2. **显式配置** —— 在 `[[sample_groups]]` 表中列出样本名称

这里，`[[sample_groups]]` 表定义了三个样本（`sampleA`、`sampleB`、`sampleC`），因此 `preprocess` 规则会展开为三个可以并行运行的独立作业。

有关所有展开来源（文件发现、配对、样本组）以及正则约束，请参阅[通配符参考](../reference/wildcards.md)。

### 资源声明 {#resource-declarations}

每条规则都可以声明其资源需求：

```toml
[rules.resources]
threads = 4     # CPU cores needed
memory = "8G"   # RAM needed (supports G, M, K, T suffixes)
```

`[defaults]` 部分为未指定资源的规则提供回退值。

### 扇出 / 扇入 {#fan-out-fan-in}

- **扇出**：`preprocess` 和 `analyze` 规则为每个样本创建一个作业 → 并行执行
- **扇入**：`aggregate` 规则将所有按样本生成的结果收集到一个输出中

这个示例显式写出扇入输入，以保持简洁。在真实工作流中，[`expand_inputs`](../reference/wildcards.md#gathering-inputs-with-expand_inputs) 会根据样本列表自动推导这些输入。完整机制见[扇出与扇入](../reference/wildcards.md#fan-out-vs-fan-in)。

## 运行工作流 {#running-the-workflow}

### 验证 {#validate}

```bash
$ oxo-flow validate examples/gallery/03_parallel_samples.oxoflow
✓ examples/gallery/03_parallel_samples.oxoflow — 3 rules, 2 dependencies

  ⚠ Warning: The following input files do not exist:
    - raw/sampleA.txt
    - raw/sampleB.txt
    - raw/sampleC.txt
```

只有原始输入文件会被报告：`analysis/sampleA.stats.txt`（以及其他样本的对应文件）由通配符输出模板 `analysis/{sample}.stats.txt` 生成，因此 validate 能识别出其生产者，不会将其判定为缺失。关键在于 `✓` 那一行 —— validate 以 0 退出，工作流结构正确；在数据准备好之前，出现输入缺失警告是预期行为（[详情](index.md#reading-the-example-output)）。

### DAG 结构 {#dag-structure}

```mermaid
graph TD
    A1[preprocess_all_sampleA] --> B1[analyze_all_sampleA]
    A2[preprocess_all_sampleB] --> B2[analyze_all_sampleB]
    A3[preprocess_all_sampleC] --> B3[analyze_all_sampleC]
    B1 --> C[aggregate]
    B2 --> C
    B3 --> C
```

本图展示的是**展开后**的运行时 DAG（`oxo-flow graph --expanded`：7 条规则、6 条依赖）—— 模板图（`oxo-flow graph`）只有 3 条规则、2 条依赖，即 `preprocess → analyze → aggregate`。实例名在规则名与样本值之间带上 `[[sample_groups]]` 的组名（`all`）：`preprocess_all_sampleA`。`aggregate` 没有通配符路径，因此保持单实例，依赖全部三个 `analyze_*` 任务。

## 接下来？ {#whats-next}

!!! note "输入数据"

    `raw/{sample}.txt` 输入是占位符 —— 运行工作流前请创建自己的文件
    （例如 `mkdir -p raw && for s in sampleA sampleB sampleC; do echo "$s" >
    raw/$s.txt; done`）。

继续阅读[分散-汇集](scatter-gather.md)，了解如何按染色体拆分工作、并行处理各分区并合并结果。
