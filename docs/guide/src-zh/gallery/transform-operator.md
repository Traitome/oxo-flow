# 10 — Transform 运算符 {#10-transform-operator}

!!! info "中文翻译说明"
    本页由 coding agent 直接依据英文原文逐页翻译；命令、代码、路径和诊断标识符保持不变。如语义存在疑问，请以英文原文为准；欢迎提交术语或译文修正。

    [阅读英文原文](https://oxo-flow-docs.invalid/latest/gallery/transform-operator/)

将拆分 → 映射 → 合并的分散-汇集模式统一为一条规则声明 —— 类似于 dplyr 的 `group_by() %>% summarize()` 或 pandas 的 `groupby().apply()`。这是分散-汇集工作流的推荐模式。

!!! info "涵盖的概念"

    - 统一的拆分 → 映射 → 合并运算符
    - 分块级并行（`by`、`values_from`）
    - 自动合并（`aggregate`）或显式合并 shell
    - 分块清理（`cleanup = true`）

## 工作流定义 {#workflow-definition}

```toml
# examples/gallery/10_transform_operator.oxoflow
--8<-- "examples/gallery/10_transform_operator.oxoflow"
```

## 关键概念 {#key-concepts}

### Transform 运算符 {#the-transform-operator}

单条规则声明可以展开为多个 map 分块，以及一个可选的合并步骤：

1. **拆分**：按变量（`by`）配合显式 `values`、配置引用（`values_from`）、实例数量（`n`，生成标签 `"0"`…`"n-1"`，不会切分输入数据），或 `glob` 来划分工作
2. **映射**：针对每个拆分值并行运行一次 `map` 命令
3. **合并**：使用显式 `shell` 命令或自动聚合（`aggregate = true`，`method = "concat" | "json_merge"`）合并分块输出

各分块独立重试（规则上的 `retries`）；只有全部分块成功后，合并步骤才会运行。

### 展开后的规则命名 {#expanded-rule-naming}

Transform 规则会展开为：

- Map 规则：`{rule_name}_{split_value}`（例如 `variant_calling_chr1`）
- 合并规则：`{rule_name}_combine`（例如 `variant_calling_combine`）

### 分块输出 {#chunk-outputs}

每条 map 规则都写入根据声明输出推导出的内部分块路径：

- `.oxo-flow/chunks/{by}/{value}.{ext}` —— 其中 `{ext}` 是声明输出的**完整**扩展名（例如 `g.vcf.gz`），以便工具能从文件名推断文件格式。没有输出的规则使用 `.out`。
- 合并规则通过 `{chunks}` 接收所有分块路径（以空格分隔）。请按工具要求包装它们 —— 例如 GATK 的 `GatherVcfs` 需要在每个输入前加 `-I`（示例使用 `for` 循环添加）。
- 设置 `cleanup = true` 时，整个运行成功结束后会删除分块文件（空分块目录也会清理；仍包含其他规则分块的目录会保留）。运行失败时保留分块以便调试。

## 运行工作流 {#running-the-workflow}

### 实时运行的演示数据 {#demo-data-for-a-live-run}

与显式分散-汇集模式一样，演示需要 `aligned/sample.bam` 和 `config.reference` 中的参考序列。拆分值是标签（每个 map 分块进行一次 `{chr}` 替换），因此一个小型多染色体参考序列就足够，其 contig 名称需与 `config.chromosomes` 匹配：FASTA + `bwa index` + `samtools faidx` + `samtools dict`，并将所有 reads 比对、排序到 `aligned/sample.bam`。

### 验证 {#validate}

```bash
$ oxo-flow validate examples/gallery/10_transform_operator.oxoflow
✓ examples/gallery/10_transform_operator.oxoflow — 2 rules, 0 dependencies
```

### DAG 结构 {#dag-structure}

```mermaid
graph TD
    B1["variant_calling_chr1"] --> C["variant_calling_combine"]
    B2["variant_calling_chr2"] --> C
    B3["variant_calling_chr3"] --> C
    B4["variant_calling_chr4"] --> C
    B5["variant_calling_chr5"] --> C
```

本图展示的是**展开后**的运行时 DAG（`oxo-flow graph --expanded`：11 条规则、5 条依赖）。模板图（`oxo-flow graph`）只有 `variant_calling` 和 `parallel_qc` 两条规则且没有边 —— 分块拆分和合并边在展开时才出现。`parallel_qc`（模式 B）以相同方式展开 —— 五个分块规则（`parallel_qc_chr1` … `parallel_qc_chr5`）与上面的 map 规则并行运行，但没有合并步骤，因此为便于阅读，图中仅展示模式 A 的展开结果。

!!! note "实时运行验证结果"
    在与分散-汇集示例相同的模拟五染色体测试数据上，模式 A 的合并输出与工作流 04 的显式汇集路径**逐字节一致**（已通过 md5 验证），模式 B 的逐染色体 flagstat 分块之和恰好等于 BAM 的 reads 总数（5 × 1,470 = 7,350），确认分块划分覆盖了每条 read。

## 适用场景 {#use-cases}

- **逐染色体变异检测** —— 按染色体分散 GVCF 检测，使用 `GatherVcfs` 合并
- **独立的分块质控** —— 每条染色体分别执行 flagstat / 覆盖度指标，无需合并
- **在声明域上扇出** —— 对每个值（染色体、样本、分片文件）重复执行命令并拼接结果。拆分值是标签：引擎不会替你切分输入，因此 `map` 命令（或包含 `{split_var}` 的输入路径）必须选择每个实例对应的数据切片

## 接下来？ {#whats-next}

有关完整的 `transform` 运算符规范，请参阅[工作流格式参考](../reference/workflow-format.md#transform-unified-scatter-gather-operator)，或重新阅读[分散-汇集](scatter-gather.md) 以了解显式多规则模式。
