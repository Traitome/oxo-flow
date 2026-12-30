# oxo-flow template {#oxo-flow-template}

!!! info "中文翻译说明"
    本页由 coding agent 直接依据英文原文逐页翻译；命令、代码、路径和诊断标识符保持不变。如语义存在疑问，请以英文原文为准；欢迎提交术语或译文修正。

    [阅读英文原文](https://oxo-flow-docs.invalid/latest/commands/template/)

根据预定义画廊模板生成工作流。

## 用法 {#usage}

```
oxo-flow template [OPTIONS] [TEMPLATE]
```

## 说明 {#description}

不带参数调用时列出可用模板。提供模板名称时，基于该模板生成 `.oxoflow` 文件，并适当替换工作流名称。

`TEMPLATE` 按精确文件名主干（`03_parallel_samples`）或其描述性名称（去掉数字前缀后的主干，`parallel_samples`）匹配。部分后缀不是别名：`rnaseq` 会被拒绝，而不会静默解析到两个 RNA-seq 模板之一，并且错误会列出最接近的主干（`did you mean: 06_rnaseq_quantification, 09_single_cell_rnaseq?`）。

模板来自[工作流画廊](../gallery/index.md)，从单规则 hello-world 到参考规模的多组学流水线不等。画廊在构建时嵌入二进制，因此无论从发布版安装还是从源码检出运行，行为均相同。与画廊文件一样，生成的模板保留其教学注释且不处于规范的 `format` 形式，因此 `oxo-flow format --check` 会按生成状态报告它需要格式化——先对编辑后的副本格式化一次，再强制 `--check`（见 [`format`](format.md#check-formatting-in-ci)）。

引用辅助文件的模板会将它们复制到生成工作流旁，使生成流水线立即可完整运行。这包括报告脚本和报告模板（`09_single_cell_rnaseq`、`11_conditional_workflow`、`14_paired_experiment_control`、`15_paired_experiment_control_pairs`），以及模板 04-15 中由 `conda = "envs/..."` 引用的 conda 环境定义。

## 选项 {#options}

| 选项 | 说明 |
|--------|-------------|
| `-o, --output <OUTPUT>` | 输出文件或目录（尾随斜杠强制为目录，不存在时创建）。默认为当前目录，文件名使用模板名去掉数字前缀（例如 `01_hello_world` → `hello_world.oxoflow`） |
| `--ai` | 根据自然语言描述使用 AI 生成工作流 |
| `--force` | 配合 `--ai`：无需确认覆盖已有目标。未指定时，若目标已存在，交互式终端会请求确认，非交互会话则拒绝。保护在任何付费生成前运行 |
| `--from-url <URL>` | AI 生成所用参考材料 URL（可重复） |
| `--from-file <PATH>` | AI 生成所用参考材料文件（可重复） |
| `--ai-max-retries <N>` | 生成编排器的最大 AI 纠正轮数——知识查找和纠正过程共享此预算（默认 10，可通过配置中的 `[ai] max_retries` 覆盖；该标志接受 0-100 整数并在参数解析时拒绝超出范围的值，配置值必须是 0 到 100 之间的整数，解析后的预算为 `0` 时钳制为一轮，因此首次提供商调用仍会发生）。它限制**生成**轮数；[`run`](run.md#options)/[`dry-run`](dry-run.md#options)/[`resume`](resume.md#options) 上恢复侧的 `--ai-max-retries`（默认 1，失败调用恢复尝试次数）是独立参数 |
| `--ai-team-profile <PROFILE>` | 生成团队 profile：`compact`（一个代理 + 引擎门禁，默认）或 `full`（增加任务契约、确定性 Curator 简报和有界修复的独立审查）。覆盖配置中的 `[ai] team_profile` |
| `--ai-attempts <N>` | 整次生成的新抽样尝试次数（best-of-N：最多 N 次独立尝试；第一个通过确定性门禁的结果胜出，因此只有先前失败时才为后续尝试付费）[默认：1] |
| `--ai-contract-feedback` | 仅限评测框架：在生成循环中额外运行引擎 BioTypes（`TYPE-*`）、科学预检（`SCI-*`）和 `deep_check`（`D00*`）契约检查，并将**阻塞**发现作为纠正轮反馈。建议性发现不反馈（deep-check D003/D004、无法验证的 TYPE-008/009/010、运维性 `SCI-*`）；2026-11-28 开发集测试活动表明，围绕它们循环会耗尽纠正预算。默认关闭（普通用户仍仅获得语法 + 结构反馈，行为不变）；消融框架为 Arm C（`full-contract`）启用，为 Arm B（`syntax-only`）省略 |

## 示例 {#examples}

```bash
# List all available templates
oxo-flow template

# Generate the hello-world template in the current directory
oxo-flow template 01_hello_world

# Generate to a specific file
oxo-flow template 06_rnaseq_quantification -o my_rnaseq.oxoflow

# Generate into a specific directory
oxo-flow template 07_wgs_germline -o projects/wgs/
```

## 可用模板 {#available-templates}

| 名称 | 说明 |
|------|-------------|
| `01_hello_world` | 最小单规则工作流 |
| `02_file_pipeline` | 线性三步骤文件处理 |
| `03_parallel_samples` | 带通配符的并行样本处理 |
| `04_scatter_gather` | 基于染色体的 scatter-gather 模式 |
| `05_conda_environments` | 多环境工作流 |
| `06_rnaseq_quantification` | RNA-seq 定量流水线 |
| `07_wgs_germline` | WGS 生殖系变异检测 |
| `08_multiomics_integration` | 多组学整合 |
| `09_single_cell_rnaseq` | 单细胞 RNA-seq 处理 |
| `10_transform_operator` | Transform 运算符演示 |
| `11_conditional_workflow` | 条件执行 |
| `12_cohort_analysis` | 队列级 QC 聚合 |
| `13_simple_variant_calling` | 简单生殖系变异检测 |
| `14_paired_experiment_control` | 体细胞变异检测（单对） |
| `15_paired_experiment_control_pairs` | 体细胞变异检测（多对） |
| `16_16s_qiime2_amplicon` | 使用 QIIME2 的 16S 扩增子分析 |
| `17_typed_variant_calling` | 带类型生殖系变异检测（每条边均有 `[types.*]` 契约） |

## 另请参阅 {#see-also}

- [工作流画廊](../gallery/index.md)——每个模板的详细说明
- [oxo-flow init](init.md)——从零搭建新项目
