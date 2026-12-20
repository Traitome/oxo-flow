# 生成报告 {#generate-reports}





!!! info "中文翻译说明"
    本页由 coding agent 直接依据英文原文逐页翻译；命令、代码、路径和诊断标识符保持不变。如语义存在疑问，请以英文原文为准；欢迎提交术语或译文修正。

    [阅读英文原文](https://traitome.github.io/oxo-flow/latest/how-to/generate-reports/)

本指南介绍如何使用 oxo-flow 报告系统，从工作流执行生成结构化 HTML、JSON、Markdown 和 PDF 报告。

---

## 概览 {#overview}

报告基于**执行事实**构建：先运行工作流，报告展示实际发生的内容 —— 展开后的命令、逐规则退出码、带记录校验和的真实文件，以及失败运行的失败诊断。没有检查点时，报告只展示模板级数据，绝不会声称工作流已运行。

报告由可插拔部分（键值对、表格、叙述文本）组装 —— 架构见[报告系统](../reference/reporting-system.md)。

---

## 基本报告生成 {#basic-report-generation}

从工作流文件生成报告：

```bash
# HTML report (default; format also inferred from the -o extension)
oxo-flow report pipeline.oxoflow

# JSON report (the versioned data model behind every view)
oxo-flow report pipeline.oxoflow -o report.json

# Markdown report (git-friendly GFM tables)
oxo-flow report pipeline.oxoflow -f md -o REPORT.md

# Write to a specific file
oxo-flow report pipeline.oxoflow -f html -o results/report.html
```

可复现 CI 输出：`--ci` 固定生成时间戳（设置时使用 `SOURCE_DATE_EPOCH`），并排序所有列表，因此相同状态生成逐字节相同的报告 —— 可安全 diff 和提交。

---

## 导出声明的软件版本 {#export-declared-software-versions}

为依赖审计，以 nf-core 风格导出工作流**声明**的 `versions.yml`，并在 CI 中比较：

```bash
oxo-flow report pipeline.oxoflow --versions-yml versions.yml
```

每条规则记录声明的后端 —— docker `image:tag`、模块 `(tool, version)`、conda/mamba/pixi 环境文件和带 sha256 内容哈希的 `venv_requirements` 文件（裸 `venv` 目录路径按声明记录，无哈希）。工作流使用固定 git `[[include]]` 时，YAML 还在 `workflow.includes` 下列出每个解析后的提交 SHA —— 因此在 CI 中比较文件也能捕获模块漂移，而不只是引擎/工作流变化。这是静态声明（引擎从不执行任何内容收集），因此不包含解析后的运行时包版本；每条条目都带此说明。`-` 将 YAML 写入 stdout。

---

## 报告内容 {#report-contents}

生成的报告包括：

| 部分 | 内容 |
|---|---|
| **仪表板** | 流水线状态（诚实：未运行时显示“No execution data”）、任务数、总运行时间 |
| **执行状态** | 逐规则状态、实际时间和退出码（需要检查点） |
| **失败诊断** | 失败规则：退出码、受影响下游规则、stderr 摘录、建议下一步（仅在规则失败时） |
| **AI 修复** | AI 修复循环：已应用修复、验证重试尝试与结果（仅有检查点修复记录时） |
| **临床合规** | 静态能力声明 —— 仅用于显式临床工作流或列入 `[report].sections`；不生成临床数据 |
| **工作流信息** | 名称、版本、规则总数、检测到的域、`[config]` 变量 |
| **命令** | 实际运行的命令（已展开）；无执行记录时声明模板带显式回退标签 |
| **文件清单** | 真实文件：检查点记录的输入（路径、大小、mtime）和输出（sha256 + 磁盘大小/mtime）；被 `cleanup = true` 删除的 transform 分块中间文件以“按设计清理”标记列出，而非缺失状态 |
| **指标** | 从工作目录下真实工具输出解析的质控指标（fastp、flagstat、STAR、featureCounts、bcftools、kraken2），每个工具 × 样本一个子部分，带 Pass/Warn/Fail 标志 —— 无法解析任何内容时隐藏 |
| **样本矩阵** | 来自检查点展开实例名称的规则 × 样本状态网格 —— 无检查点或样本定义时隐藏 |
| **资源核算** | 通过 `--acct` 从 sacct CSV 导入的集群核算（Rule/State/Elapsed/CPU Time/Max RSS） |
| **环境** | 引擎版本、平台和工作流规则声明的环境 |
| **来源** | 引擎版本、工作流文件 sha256、检查点位置；以及工作流 git HEAD 和每个固定 git `[[include]]` 及其解析提交 SHA 的一行（`Include <repo>@<ref> <path>`） |
| **软件版本** | 逐规则声明软件，nf-core 风格：docker `image:tag`、模块 `tool/version`、带 sha256 哈希的环境文件 —— 静态声明，刻意不记录运行时包版本 |
| **任务摘要** | 逐规则任务、类型、输入、输出、环境和资源表 |
| **规则说明** | 逐规则 `report` 注解渲染为 Markdown（每个执行实例一个子部分）—— 在规则上设置 `report = "caption"` 或 `report = { file = "notes/qc.md", caption = "…" }` |
| **聚合指标** | 跨所有已解析工具的 MultiQC 风格样本 × 指标矩阵，以及 `*_mqc.json` 自定义内容 |

各部分会适应可用执行数据 —— 例如**执行状态**和**失败诊断**仅在检查点存在时出现 —— 所有部分（包括**任务摘要**）都可通过 `[report].sections` 过滤。使用 `oxo-flow report WF --list-sections` 列出全部（16 部分；**资源核算**不在其中，因为它在标准构建后由 `--acct` 导入追加，不能通过 `[report].sections` 过滤）。

---

## 在 `.oxoflow` 中配置报告 {#report-configuration-in-oxoflow}

在工作流文件添加 `[report]` 部分以过滤报告部分：

```toml
[report]
sections = ["universal", "workflow-info", "commands", "failure-diagnosis"]
```

> **注意 —— 部分支持**：三个字段中，`sections` 按生成器**名称**过滤报告包含的已注册部分（`universal`、`execution-status`、`failure-diagnosis`、`ai-repair`、`clinical-compliance`、`workflow-info`、`commands`、`file-manifest`、`environment`、`metrics`、`sample-matrix`、`provenance`、`task-summary`、`software-versions`、`rule-captions`、`aggregate-metrics`）。`template` 会被**消费**（见下文）；`format` 作为默认输出格式被**消费**：`report` 未传 `-f` 且 `-o` 扩展名未指明格式时，使用首个 `format` 条目。

### 字段 {#fields}

| 字段 | 类型 | 描述 |
|---|---|---|
| `template` | 字符串 | 报告模板：内建名称 `"report.html"`，或模板文件路径（先相对于工作流文件目录，再相对于当前目录解析）。仅适用于 HTML 输出；渲染失败会警告并回退到默认渲染器（`--strict` 时退出 2） |
| `format` | 数组 | 默认输出格式。优先级：显式 `-f`；否则可识别的 `-o` 扩展名（`json`、`md`、`pdf`）；否则 **首个** `format` 条目（`html`、`json`、`md`、`pdf`）；否则 `html`。列出多个条目时使用首个并警告多余项（`--strict` 时失败） |
| `sections` | 数组 | 按生成器名称包含的部分（见上文） |

### 自定义模板 {#custom-templates}

`[report].template` 将自定义 [Tera](https://tera.netlify.app/) 模板接入 HTML 渲染：

```toml
[report]
template = "report.html"        # the built-in template (the default)
# template = "my_report.tera"   # or a file: workflow dir first, then cwd
```

脚手架生成的 `report-template.tera`（来自 `oxo-flow report --init-template`）是良好起点。内建模板就是 `report.html`，在顶层部分和子部分渲染所有 `ReportContent` 变体 —— Text、Markdown、Html（原始标记）、Table、KeyValue、Json、Chart（条形按最大值缩放）、QcStatus、QcIndicatorGroup、Hierarchy 和 ScatterPlot；文件名不以 `.html`/`.htm`/`.xml` 结尾的自定义模板（如脚手架文件）注册在 `custom.html` 下，使 Tera 像内建模板一样对 `{{ variables }}` 进行 HTML 转义。使用 `-f json`/`-f md`/`-f pdf` 时跳过模板并附说明 —— 它仅适用于 HTML 输出。

---

## HTML 报告 {#html-reports}

HTML 报告是自包含单文件文档，内嵌 CSS（深色模式、打印样式、可访问性地标）。用户控制的字符串 —— 工作流和规则名称、命令、文件路径 —— 均经过 HTML 转义，因此可安全打开和分享。可在任意浏览器打开：

```bash
oxo-flow report pipeline.oxoflow -f html -o report.html
open report.html   # macOS
xdg-open report.html   # Linux
```

---

## JSON 报告 {#json-reports}

JSON 报告使用相同数据模型，机器可读，包含 `schema_version`、`command: "report"` 标签和来源字段（`workflow_path`、`checkpoint_path`）：

```bash
oxo-flow report pipeline.oxoflow -f json -o report.json
# stdout stays pipe-safe: diagnostics and --ai output go to stderr
oxo-flow report pipeline.oxoflow -f json | jq .schema_version
```

输出结构示例：

```json
{
  "schema_version": 1,
  "command": "report",
  "title": "my-pipeline Report",
  "generated_at": "2026-08-13T03:47:43Z",
  "workflow_name": "my-pipeline",
  "workflow_version": "1.0.0",
  "checkpoint_path": "/path/to/.oxo-flow/checkpoint.json",
  "workflow_path": "/path/to/my-pipeline.oxoflow",
  "sections": [
    {
      "title": "Workflow Information",
      "id": "workflow-info",
      "content": {
        "type": "KeyValue",
        "pairs": [
          ["Name", "my-pipeline"],
          ["Version", "1.0.0"],
          ["Total Rules", "7"],
          ["Detected Domain", "Generic"]
        ]
      },
      "subsections": []
    }
  ],
  "metadata": {}
}
```

---

## PDF 报告 {#pdf-reports}

PDF 报告通过外部 `wkhtmltopdf` 二进制从 HTML 报告转换：

```bash
brew install wkhtmltopdf   # macOS
apt install wkhtmltopdf    # Linux
```

```bash
oxo-flow report pipeline.oxoflow -f pdf -o report.pdf
```

未安装 `wkhtmltopdf` 时命令优雅降级：写入可打印 HTML 文件（`<workflow.name>_report.html`）并警告，而不是失败。注意 wkhtmltopdf 上游项目已归档 —— HTML 输出是可移植、默认支持的格式。

也可输出原始 `wkhtmltopdf` 命令用于脚本或自定义处理：

```bash
oxo-flow report pipeline.oxoflow -f pdf-command
```

---

## R 友好导出（`--r-data`） {#r-friendly-export-r-data}

`--r-data <DIR>` 为下游 R 分析写入两个 TSV 文件（报告之外）：

```bash
oxo-flow report --run results/experiment1 --r-data analysis/
# analysis/sample_table.tsv   sample  group
# analysis/metrics.tsv        rule  wall_time_secs  max_memory_mb  status
```

`sample_table.tsv` 将每个样本映射到组（来自 `[[sample_groups]]` 和 `[[pairs]]`）；`metrics.tsv` 每条规则一行，包含实际时间、峰值内存和状态（`success` / `skipped_by_when` / `failed` / `-` —— `when` 门禁为 false 的规则报告为 `skipped_by_when`，绝不是 `failed`；参见[条件规则](conditional-rules.md)）。无检查点时文件仅含表头，并附原因说明。值经过 TSV 消毒（替换制表符和换行），因此名称绝不会破坏列布局。

---

## 自动快照 {#automatic-snapshots}

每次 `oxo-flow run` / `oxo-flow resume` 在运行后自动写入 JSON 报告快照 —— 无需报告步骤：

- `.oxo-flow/reports/report-<UTC timestamp>.json` —— 完整报告数据模型（同一秒内两个快照带 `-N` 后缀）
- `.oxo-flow/reports/index.json` —— `{generated_at, workflow, checkpoint, report}` 条目的 JSON 数组，按 `generated_at` 排序；最后一条为最新快照

通过 `--no-report-snapshot` 禁用（用于 `run` 或 `resume`）。快照失败仅为警告 —— 报告故障绝不会使运行失败。`report` 自身自动发现的输出也写入同一目录。

---

## 程序化报告生成 {#programmatic-report-generation}

也可使用核心库程序化生成报告：

```rust
use oxo_flow_core::report::{Report, ReportSection, ReportContent};

let mut report = Report::new("My Report", "pipeline", "1.0.0");

report.add_section(ReportSection {
    title: "Summary".to_string(),
    id: "summary".to_string(),
    content: ReportContent::KeyValue {
        pairs: vec![
            ("Total Samples".to_string(), "24".to_string()),
            ("Pass Rate".to_string(), "95.8%".to_string()),
        ],
    },
    subsections: vec![],
});

let html = report.to_html();
let json = report.to_json().unwrap();
let markdown = report.to_markdown();
```

---

## 另请参阅 {#see-also}

- [报告系统](../reference/reporting-system.md) —— 架构与部分模型
- [`report` 命令](../commands/report.md) —— CLI 参考
