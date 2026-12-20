# `oxo-flow info` {#oxo-flow-info}







!!! info "中文翻译说明"
    本页由 coding agent 直接依据英文原文逐页翻译；命令、代码、路径和诊断标识符保持不变。如语义存在疑问，请以英文原文为准；欢迎提交术语或译文修正。

    [阅读英文原文](https://traitome.github.io/oxo-flow/latest/commands/info/)

从工作流文件派生目录元数据——即 oxo-community 目录在每个工作流页面上展示的机器可校验子集（包括参数表）。

---

## 用法 {#usage}

```
oxo-flow info [OPTIONS] <WORKFLOW>
```

---

## 参数 {#arguments}

| 参数 | 描述 |
|---|---|
| `<WORKFLOW>` | `.oxoflow` 工作流文件的路径 |

---

## 选项 {#options}

| 选项 | 短选项 | 描述 |
|---|---|---|
| `--format <FORMAT>` | | 输出格式：`json`（默认，机器可读，输出到 stdout）或 `text`（人类可读的摘要） |

---

## 输出（JSON） {#output-json}

```json
{
  "name": "simple-variant-calling",
  "version": "1.0.0",
  "rule_count": 7,
  "tools": ["alignment", "fastp", "gatk", "qc"],
  "resources": { "max_threads": 16, "max_memory": "32G" },
  "environments": { "conda": 3, "singularity": 4 },
  "config": [
    {
      "key": "reference",
      "default": "/data/reference/GRCh38.fa",
      "value_type": "string",
      "used_by": ["apply_bqsr", "base_recalibrator", "bwa_align", "haplotype_caller"]
    }
  ],
  "sample_groups": [
    { "name": "samples", "samples": ["NA12878", "NA12891", "NA12892"] }
  ],
  "pairs": [],
  "references": [],
  "input_dirs": ["aligned", "dedup", "raw", "recal", "trimmed"],
  "output_dirs": ["aligned", "dedup", "qc", "recal", "trimmed", "variants"],
  "git_sha": "8f005dab60a0ce024acc5048885d88e246119b5c",
  "git_remote": "https://github.com/example/simple-variant-calling.git",
  "git_describe": "v0.37.0"
}
```

- **`git_sha` / `git_remote` / `git_describe`** — 当工作流位于 git 仓库内时，其 git 身份信息：HEAD 提交 SHA、`origin` 远程 URL，以及最近的标签（`git describe --tags --always`，在无标签历史上回退为缩写 SHA）。在 git 仓库之外，这三个键会**完全省略**（绝不会是 `null`），因此目录使用方可以直接测试其是否存在。该 SHA 与运行检查点中记录的 `workflow_git_sha` 一致（参见[工作流版本控制](../reference/versioning.md)）。

- **`config`** — 每个 `[config]` 参数及其默认值、派生类型（`string` / `int` / `float` / `bool` / `array` / `table`）、引用它的规则（shell、脚本、输入或输出中的 `{config.<key>}`，以及 `when` 条件中不带花括号的 `config.<key>`），并且——当工作流为该键添加注释时——其 `description` 逐字取自 `[config]` 节注释。已声明参数（`key = { default, type, … }`）根据声明元数据呈现其带类型的默认值。键已排序，规则列表已排序。引擎注入的键会被排除——运行时变动键（`samples_list`、`pairs_list`、`samples_*`）、引用型键控配置值（`config.<reference name>` = 其输出），以及由 `reference_dir` 派生的路径——`config_keys` 携带仅键名列表。
- **`config[].description`** — 可选；仅当该键有注释时存在。紧邻键行上方的一段连续 `#` 行（中间没有空行）即为描述，以换行符连接，从而保留作者的行结构；键行本身末尾的 `#` 注释作为回退。空的 `#` 行和纯装饰行（`# ----`）会被丢弃。横幅行（`# --- section ---`）充当分节标记：当该块同时包含常规文本时丢弃，否则保留并去掉其中的短横线。多行值内部的注释（例如数组中的 `#` 行）绝不会关联，而 `[config.<name>]` 子表头之上的注释描述的是表键本身。include 文件也会贡献描述（首个定义优先；include 失败会被静默跳过）。
- **`tools`** — conda/mamba 环境 YAML 文件名主干和容器镜像名称（去除注册表路径和标签），去重并排序。通过执行器使用的同一解析器，从每条规则的**有效**环境派生——其自身的 `[rules.environment]`、由 `env_group` 选择的 `[env_groups.<name>]`，或 `[defaults] environment`——因此分组或默认的后端绝不会被误报为 `system`。
- **`environments`** — 按环境后端统计的规则数量，基于相同的有效环境：选择 `[env_groups.<name>]` 的规则计入该组的后端，而不是 `system`。
- **`resources`** — 在应用默认值后的视图上，跨规则的最大线程数/内存（与引擎在运行时使用的值相同），采用胜出规则的原始字符串格式。
- **`input_dirs` / `output_dirs`** — 每条规则输入/输出模式的顶层目录，去重并排序。`{config.key}` 占位符会先根据 `[config]` 解析，因此像 `{config.out_dir}/{sample}.txt` 这样由配置路由的输出会报告 `out_dir` 的值。`{sample}` 风格的通配符在运行时按样本解析，因此被排除。

---

## 示例 {#examples}

### 在运行前检查工作流 {#inspect-a-workflow-before-running-it}

```
oxo-flow info --format text workflow/rnaseq.oxoflow
```

```
Workflow: rnaseq v0.37.0
Rules: 44
Config keys: fasta = refs/genome.fa, reads_dir = test/fixtures/raw, ...
```

`text` 格式会打印与 JSON 相同的派生字段，每行一个（`Input dirs: …`、`Output dirs: …`、…）——它是对同一份元数据的呈现，而不是单独的来源。

### 为目录流水线提供输入 {#feed-the-catalog-pipeline}

oxo-community 目录从 JSON 输出派生其每个工作流的参数表，并将其作为 `data/configs.json` 提交到站点仓库——每当工作流发生变化时，使用 `scripts/regen-configs.py` 重新生成。
