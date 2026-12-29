# `oxo-flow report` {#oxo-flow-report}

根据工作流执行情况生成报告。

报告基于**执行事实**构建：运行中发生了什么，报告就展示什么——实际运行的展开命令、逐规则退出码、带记录校验和的实际文件，以及失败运行的失败诊断。没有检查点时，报告只如实展示模板级数据，绝不会声称工作流已经运行。

---

## 用法 {#usage}

```
oxo-flow report [OPTIONS] [WORKFLOW]
```

`WORKFLOW` 可选：省略时自动发现工作流（及其检查点）——见 [工作流发现](#workflow-discovery)。

---

## 参数 {#arguments}

| 参数 | 说明 |
|---|---|
| `[WORKFLOW]` | `.oxoflow` 工作流文件路径（可选——省略时自动发现） |

---

## 选项 {#options}

| 选项 | 简写 | 默认值 | 说明 |
|---|---|---|---|
| `--format` | `-f` | 推断 | 输出格式：`html`、`json`、`md`、`pdf` 或 `pdf-command`。省略时依次从 `-o` 扩展名、第一条 `[report].format` 推断，否则为 `html` |
| `--output` | `-o` | stdout | 输出文件路径（`-` 写入 stdout）。自动发现的运行默认为 `.oxo-flow/reports/report-<UTC timestamp>.<ext>`——扩展名跟随请求格式（`md`/`json`/`pdf`/`html`） |
| `--checkpoint` | — | `.oxo-flow/checkpoint.json` | 用于执行指标的检查点文件路径 |
| `--run` | — | — | `DIR`——先前运行的工作目录：自动发现其中的工作流和检查点。与显式 `WORKFLOW` 冲突（用法错误，退出 `1`） |
| `--failed` | — | — | 以失败为重点的报告：失败诊断为第一节（仅在存在失败时） |
| `--plan` | — | — | 仅模板报告——忽略执行数据（无需检查点，无“无检查点”警告） |
| `--ai` | — | — | AI 结果解读——打印到 stderr，并作为明确标记的 AI 生成部分纳入报告 |
| `--workdir` | `-d` | — | 查找 `.oxo-flow` 的工作目录（默认：工作流文件目录） |
| `--ci` | — | — | 可复现输出：固定生成时间戳（设置时取 `SOURCE_DATE_EPOCH`，否则为 Unix epoch），使相同状态产生字节相同的报告 |
| `--no-timestamps` | — | — | 从报告省略生成时间戳 |
| `--strict` | — | — | 检查点缺失或配置模板渲染失败时失败（退出 2） |
| `--diff` | — | — | `CHECKPOINT`——将本报告检查点与另一检查点作模型级比较（stderr、终端高亮；报告仍渲染，退出码保持 0） |
| `--acct` | — | — | `PATH`——将 sacct 风格 CSV 计费数据（JobID、JobName、State、Elapsed、CPUTime、MaxRSS）导入 Resource Accounting 部分；与 `--resource-ledger` 同用时成为核对的原始调度器侧，要求 `-f json`（CSV 无法携带调度器总计、核对或冲突——该组合为用法错误） |
| `--resource-ledger` | — | — | 输出规范化的 `oxo-flow.resource-ledger/v1` 文档而非报告：`-f json`（默认）或 `-f csv`（也可从 `.csv` 的 `-o` 扩展名推断）。要求检查点。见 [资源账本](#resource-ledger-resource-ledger) |
| `--r-data` | — | — | `DIR`——将便于 R 使用的 TSV 文件（`sample_table.tsv`、`metrics.tsv`）写入 DIR |
| `--versions-yml` | — | — | `PATH`——导出逐规则**声明**软件的 nf-core 风格 `versions.yml`（docker `image:tag`、模块 `tool/version`、带 sha256 的环境文件；`-` 写入 stdout）并退出 |
| `--list-sections` | — | — | 列出可用报告部分并退出（无需工作流） |
| `--list-templates` | — | — | 列出可用报告模板并退出（无需工作流） |
| `--init-template` | — | — | 将内置报告模板写入 `./report-template.tera` 并退出（拒绝覆盖已有文件） |
| `--verbose` | `-v` | — | 启用调试级日志 |

### 退出码 {#exit-codes}

| 代码 | 含义 |
|---|---|
| `0` | 报告已生成（包括无检查点的仅模板报告；`--diff` 始终退出 0） |
| `1` | 渲染/用法错误（例如不支持的格式、`--strict` 下多条 `[report].format`、`--diff` 缺少任一检查点、`--acct` 与 `--resource-ledger -f csv` 同用、`--resource-ledger` 与报告专用标志同用、`--run` 与显式 `WORKFLOW` 同用） |
| `2` | 数据源不可用——`--strict` 下检查点缺失或配置模板渲染失败；`--resource-ledger` 找不到检查点且此前没有用法错误时（不支持的格式或 CSV + `--acct` 先以 1 退出；没有执行记录的账本并非空报告） |

参数冲突属于普通用法错误（退出 `1`），因此误用命令的每种方式共用一个退出码，退出 `2` 保留给“数据源不可用”。唯一例外是 clap 级解析错误——未知选项、缺少参数值或参数值格式错误——它退出 `2`，stderr 给出 clap 诊断且不输出报告，与 [`run`](run.md#json-output) 和 [`status`](status.md#-json-error-contract) 的文档说明一致。

通用 `run`/`dry-run` 退出码契约（0 成功、1 失败）见 [`run`](run.md#exit-codes)。

---

## 工作流发现 {#workflow-discovery}

省略 `WORKFLOW` 时，按以下顺序发现工作流和检查点：

1. **`--run DIR`**——先前运行的工作目录（其 `.oxo-flow/` 目录用于定位检查点）。
2. **`--workdir DIR`**——或零参数发现时的当前目录。

在发现目录内，首先加载 `.oxo-flow/checkpoint.json`（显式 `--checkpoint PATH` 会替换它——改为加载该文件）：

- 如果其中记录的 `workflow_path` 存在，则使用该工作流文件。
- 否则（无检查点，或检查点没有可用的 `workflow_path`），扫描目录中唯一的 `*.oxoflow` 文件——`main.oxoflow` 优先，其次是字母序第一个文件。**多个**候选属于错误：报告是一次性产物，因此命令要求显式传入 `WORKFLOW`，而不是静默挑选。
- 未找到工作流时，建议显式传入 `WORKFLOW`，或使用 `--plan` 生成仅模板报告。

检查点存在但无法读取时——非普通文件（FIFO/socket/设备），或超过 `OXO_FLOW_CHECKPOINT_MAX_BYTES` 读取上限（默认 64 MiB）——会直接拒绝并给出清晰错误，不会打开或整体缓冲。

使用 `--plan` 时完全不加载检查点：发现直接扫描工作流，报告仅展示模板级数据，没有通常的“无检查点”警告。

自动发现的运行在未给 `-o` 时写入 `.oxo-flow/reports/report-<UTC timestamp>.<ext>`（路径打印到 stderr），其中 `<ext>` 跟随请求格式（`-f md` → `.md`、`-f json` → `.json`、`-f pdf` → `.pdf`，否则 `.html`）——与 `run` 自动快照使用的目录相同（见 [报告快照](run.md#report-snapshots)）。

---

## 示例 {#examples}

### 生成 HTML 报告到 stdout {#generate-html-report-to-stdout}

```bash
oxo-flow report pipeline.oxoflow
```

### 发现并报告先前运行 {#discover-and-report-on-a-previous-run}

```bash
# Zero-arg: workflow + checkpoint auto-discovered in the current directory
oxo-flow report

# Report on a specific previous run's workdir
oxo-flow report --run results/experiment1
```

### 将 HTML 写入文件 {#write-html-to-file}

```bash
oxo-flow report pipeline.oxoflow -o report.html
```

### 生成 JSON 报告（从扩展名推断格式） {#generate-json-report-format-inferred-from-the-extension}

```bash
oxo-flow report pipeline.oxoflow -o report.json
```

JSON 是所有视图背后的带版本数据模型：包含 `schema_version`、`command: "report"` 标签和来源字段（`workflow_path`、`checkpoint_path`）。所有列表均已排序，`--ci` 下输出字节可复现——可安全 diff、提交并使用 `jq` 消费：

```bash
oxo-flow report pipeline.oxoflow --ci -o report.json && jq '.schema_version' report.json
```

### 生成 Markdown 报告 {#generate-markdown-report}

```bash
# Git-friendly GFM tables — embed in docs or commit alongside the workflow
oxo-flow report pipeline.oxoflow -f md -o REPORT.md
```

### 生成 PDF 报告 {#generate-pdf-report}

```bash
oxo-flow report pipeline.oxoflow -f pdf -o report.pdf
```

`-f pdf` 需要外部 `wkhtmltopdf` 二进制。缺失时命令会优雅降级：写入可打印 HTML 文件（`<workflow.name>_report.html`）并警告，而不是失败。注意 wkhtmltopdf 上游项目已归档——HTML 输出是默认支持的可移植格式。

### 输出 PDF 命令（用于脚本） {#output-the-pdf-command-for-scripting}

```bash
oxo-flow report pipeline.oxoflow -f pdf-command
```

### 以失败为重点的报告 {#failure-focused-report}

```bash
# Failure Diagnosis is the first section (when the run had failures)
oxo-flow report --run results/experiment1 --failed
```

### 仅模板报告 {#template-only-report}

```bash
# Ignore execution data entirely — useful for previewing a workflow design
oxo-flow report pipeline.oxoflow --plan
```

### 枚举可用部分/模板 {#enumerate-available-sections-templates}

```bash
oxo-flow report --list-sections
oxo-flow report --list-templates
```

### 搭建内置模板 {#scaffold-the-built-in-template}

```bash
oxo-flow report --init-template   # writes ./report-template.tera
```

内置模板覆盖所有 `ReportContent` 变体（Text、Markdown、Html、Table、KeyValue、Json、Chart、QcStatus、QcIndicatorGroup、Hierarchy、ScatterPlot），并用于顶层部分和子部分。

### 导出便于 R 使用的表 {#export-r-friendly-tables}

```bash
oxo-flow report --run results/experiment1 --r-data analysis/
# writes analysis/sample_table.tsv (sample, group) and
#        analysis/metrics.tsv (rule, wall_time_secs, max_memory_mb, status)
```

### 比较两个检查点 {#diff-two-checkpoints}

```bash
# Model-level diff on stderr (rules ±, status flips, benchmark deltas,
# checksum changes); the report still renders on stdout
oxo-flow report --run results/experiment1 --diff .oxo-flow/checkpoint.json
```

### 导入集群计费数据 {#import-cluster-accounting}

```bash
# `--acct` reads comma-separated CSV; ask sacct for comma delimiters
# explicitly (`--parsable2` alone emits pipe-separated output).
sacct -o JobID,JobName,State,Elapsed,CPUTime,MaxRSS --parsable2 --delimiter=, \
  > sacct.csv
oxo-flow report --run results/experiment1 --acct sacct.csv
```

### 规范化资源账本 {#normalized-resource-ledger}

```bash
# JSON document on stdout (the default format)
oxo-flow report --run results/experiment1 --resource-ledger -f json -o -

# CSV: one row per rule plus a TOTAL row (extension selects CSV)
oxo-flow report --run results/experiment1 --resource-ledger -o ledger.csv

# Reconcile the checkpoint's numbers against an independent sacct export
oxo-flow report --run results/experiment1 --resource-ledger --acct sacct.csv
```

模式、未知绝非零规则和核对语义见 [资源账本](#resource-ledger-resource-ledger)。

### 导出声明软件版本 {#export-declared-software-versions}

```bash
# stdout
oxo-flow report pipeline.oxoflow --versions-yml -

# commit the file and diff it in CI to catch undeclared dependency drift
oxo-flow report pipeline.oxoflow --versions-yml versions.yml
```

输出 nf-core 风格 `versions.yml`——与报告 [`software-versions` 部分](#software-versions-software-versions-versions-yml)数据相同；该部分记录了逐后端字段、“声明而非执行”注意事项和环境优先级（env_group > rule.environment > defaults.environment）。

---

## 数据源 {#data-sources}

报告按以下真实性顺序读取三类数据：

1. **检查点**（`.oxo-flow/checkpoint.json`）——实际发生的情况：逐规则成功/失败、退出码、展开命令、stderr/stdout 尾部（检查点携带有界内联摘录——默认每个流前 1 KiB + 后 1 KiB，`OXO_FLOW_TAIL_EXCERPT_BYTES`——失败诊断从 `.oxo-flow/rule-logs/` 下逐运行伴随文件读取完整的有界尾部，每流 `OXO_FLOW_OUTPUT_TAIL_BYTES`；伴随文件缺失或不可读时降级为内联摘录并明确说明）、耗时/峰值内存/CPU 采样基准、输入文件清单（路径、大小、mtime）和输出校验和（`sha256:`）。由 `oxo-flow run` 生成。
2. **工作流配置**——声明的规则、环境和 `[report]` 设置。仅在执行数据不存在处直接使用，并明确标记（“声明模板——无执行记录”）。
3. **运行时事实**——oxo-flow 引擎版本和平台。

如果检查点不存在，报告仅展示模板级数据并带有清晰的“No execution data”指示——绝不会声称运行发生。

### 失败诊断 {#failure-diagnosis}

失败运行报告以 **Failure Diagnosis** 部分开头：对每条失败规则，列出退出码、受影响下游规则（传递 DAG 依赖者）、可用的 stderr 摘录，以及基于常见失败特征的建议后续步骤（退出 127 命令未找到、退出 137 OOM 终止、退出 124 超时、磁盘已满等）。展示的摘录是规则**完整记录的尾部**：自 OPT-02 起，检查点记录引用伴随文件时，报告读取逐运行伴随文件（`.oxo-flow/rule-logs/…`），旧检查点则回退到内联文本。伴随文件缺失、截断或不可读时，渲染摘录并附加明确的“Stderr/Stdout Tail Unavailable”说明——绝不会静默清空诊断。

### 来源证明 {#provenance}

每份报告记录 oxo-flow 版本、工作流文件及其 `sha256` 校验和，以及构建报告所用检查点路径——报告本身就是审计轨迹锚点。工作流位于 git 仓库时，报告还注明 HEAD SHA，每个固定的 git `[[include]]` 各有独立行（`Include <repo>@<ref> <path>` → 解析时 checkout 的 HEAD SHA）——可比较 run/resume 对，证明模块内容未漂移。

检查点行记录所选环境后端的每条规则（`rule_runs.<rule>.selected_backend`，issue #1605）还会得到 `Selected backend <rule>` 行，指明解析器运行时实际选择的后端（作者 `prefer` / 操作者偏好 + 主机能力）。环境和任务汇总部分将规则归入该记录后端；尚未执行的规则回退到静态、考虑 `prefer` 的选择。

---

## 临床报告 {#clinical-reporting}

### 如实说明的范围 {#honest-scope}

报告系统**不**生成临床数据：不产变异表、不产生物标志物汇总、不生成合规审计记录。`clinical-compliance` 部分是*静态能力声明*——它指向运行中可审计的证据部分，并明确说明报告范围（生成什么、不生成什么）。它仅出现在显式临床领域工作流，或被列入 `[report].sections` 时；绝不会用于通用工作流。

### ACMG/AMP 与 AMP/ASCO/CAP 变异分类（不生成） {#acmgamp-and-ampascocap-variant-classification-not-generated}

**ACMG**（美国医学遗传学与基因组学学会）和 **AMP**（分子病理学协会）发布了生殖系解读指南；**AMP/ASCO/CAP** 发布了相关体细胞分级系统。它们是不同框架——下表仅为常见合并简写，供背景参考：

| 分级 | 分类 | 临床含义 |
|---|---|---|
| Tier I / Pathogenic | 强临床意义 | 致病；可用于患者诊疗 |
| Tier II / Likely Pathogenic | 潜在临床意义 | 与疾病关联置信度高 |
| Tier III / VUS | 意义不确定 | 证据不足；定期重新评估 |
| Tier IV / Likely Benign | 可能不致病 | 反对致病性的强证据 |
| Benign | 无临床意义 | 确认良性多态性 |

oxo-flow **不**实现变异分类模型：没有 `VariantClassification` 类型，报告不分类、不解读、不注释变异。上表仅记录外部分类框架作为背景。生成这些分类超出工作流引擎范围，需要独立解读工具以及临床证据和治理体系。

因此 `clinical-compliance` 部分只报告实际存在的可审计证据——来源证明（引擎版本、工作流校验和、逐规则环境锁身份、git HEAD、include 解析）、文件清单和执行状态；Web 运行可使用哈希链审计日志。

---

## 部分 {#sections}

报告部分由**可插拔系统**生成；每个生成器声明适用条件（例如 `failure-diagnosis` 仅在规则失败时，`execution-status` 仅在存在检查点时）。使用 `[report].sections` 过滤：

```toml
[report]
sections = ["universal", "workflow-info", "commands"]
```

- 可用内置部分 ID（过滤器使用的生成器名称）：`universal`、`execution-status`、`failure-diagnosis`、`ai-repair`、`clinical-compliance`、`workflow-info`、`commands`、`file-manifest`、`environment`、`metrics`、`sample-matrix`、`provenance`、`task-summary`、`software-versions`、`rule-captions`、`aggregate-metrics`——运行 `oxo-flow report WF --list-sections` 获取实时列表；渲染后的 HTML id 可能与生成器名称不同：`universal` 渲染为 `dashboard` 部分，`execution-status` 渲染为 `execution-status` 和 `benchmarks`
- 过滤器适用于**所有**部分，包括 `task-summary`
- 显式列出 `clinical-compliance` 会包含它，无论检测到的工作流领域为何
- `--ai` 和 `--acct` 部分在构建后追加，绝不被过滤——它们是显式请求的
- 实现 `ReportSectionGenerator` trait 可添加自定义部分生成器（见 [report.rs 源码](https://github.com/Traitome/oxo-flow/blob/main/crates/oxo-flow-core/src/report.rs)）

### 指标（从工具输出解析） {#metrics-parsed-from-tool-outputs}

`metrics` 部分解析运行工作目录下找到的**真实工具输出文件**（检查点记录的 workdir，否则为工作流文件目录——递归扫描，跳过隐藏目录和符号链接），并为每个工具 × 样本渲染一个子部分：

| 工具 | 文件模式（样本前缀） | 指标 | 标志 |
|---|---|---|---|
| fastp | `*.fastp.json`（`S1.fastp.json` → 样本 `S1`） | `total_reads`、`q30_rate`、`gc_content`、`duplication_rate` | `q30_rate`：Pass ≥ 0.85，Warn ≥ 0.75，否则 Fail；`duplication_rate` ≥ 0.5 Warn，否则 Info |
| samtools flagstat | `*.flagstat`、`*.flagstat.txt` | `total_reads`、`mapped_rate`、`properly_paired_rate` | `mapped_rate`：Pass ≥ 0.90，Warn ≥ 0.80，否则 Fail |
| STAR | `*Log.final.out` | `uniquely_mapped_pct`、`multimapping_pct` | `uniquely_mapped_pct`：Pass ≥ 70，Warn ≥ 60，否则 Fail |
| featureCounts | `*.summary` | `total_count`、`assigned_rate` | `assigned_rate`：Pass ≥ 0.60，Warn ≥ 0.40，否则 Fail |
| bcftools | `*.bcftools.stats` | `snps`、`indels`、`ts_tv_ratio` | 仅供参考（无阈值） |
| kraken2 | `*.kraken2.report`、`*.kraken.report` | `unclassified_rate` | Pass ≤ 20，Warn ≤ 40，否则 Fail（百分比尺度） |

匹配不区分大小写；文件名与模式完全相同的文件（如 `fastp.json`）解析时不归入样本。也会拾取 MultiQC 风格文件：`*_mqc.json` 按 JSON 解析，`*_mqc.yml` 跳过并给出 Scan Note（未附带 YAML 解析器）。匹配已知模式但解析失败的文件计入 **Scan Notes** 子部分——隐藏缺口的扫描器会看似完整覆盖。没有任何内容可解析时，整个部分隐藏。

### 样本矩阵 {#sample-matrix}

有检查点和样本定义（`[[sample_groups]]` 或 `[[pairs]]`）时，`sample-matrix` 部分渲染规则 × 样本网格：单元格根据检查点中引擎真实展开实例名称为 `success` / `failed` / `-`（`{rule}_{group}_{sample}`、`sample_pattern` 发现的 `{rule}_auto-discovered_{sample}`，或配对的 `{rule}_{pair_id}`）。行是基础规则名，失败优先排序，使失败样本显示在顶部。

### 软件版本（`software-versions` / `--versions-yml`） {#software-versions-software-versions-versions-yml}

`software-versions` 部分是从工作流定义提取的静态声明——引擎绝不会为生成它执行任何操作。逐规则列出声明后端：docker `image:tag`（registry 单独字段）、模块 `(tool, version)`（无版本段时注明）、conda/mamba/pixi 环境文件和带 **sha256 内容哈希**的 `venv_requirements` 文件（裸 `venv` 目录路径记录为声明但不带哈希），或未声明环境时的“系统环境”说明。解析后的运行时包版本取决于执行环境，有意**不记录**——每条都带有该注意事项。使用 `oxo-flow report --versions-yml PATH` 导出机器可读副本，在 CI 中 diff 以发现未声明的依赖漂移。

### 资源核算（`--acct`） {#resource-accounting-acct}

`--acct <FILE>` 将 sacct 风格 CSV 导入 **Resource Accounting** 部分：`Rule / State / Elapsed / CPU Time / Max RSS (MB)` 表，加上导入来源和如实说明的覆盖范围，列出无记录的规则。文件必须为逗号分隔；SLURM 导入前用 `sacct --parsable2 --delimiter=,` 请求逗号分隔符（或将管道输出转换为逗号）。列检测基于表头且不区分大小写；`JobName`、`State`、`Elapsed`、`CPUTime` 和 `MaxRSS` 必需。`JobID` 可选；提供时，行按调度器提交分组（分配行及其 `.batch`/`.extern`/step 行），重试规则使用最新尝试——数字 ID 最大者获胜，按数值比较，因为调度器 ID 单调分配。提交内 `MaxRSS` 和 `CPUTime` 取所有行最大值（SLURM 记录在 step 行而非分配行），`Elapsed` 和 `State` 来自分配行。数组元素共享基础作业 ID（`12345_1` 属于 `12345`），因此导出若按同一提交报告，会聚合为一条记录——取元素最大值而非求和。`Elapsed`/`CPUTime` 是时长，由共享的 `oxo_flow_core::backend::cluster::parse_accounting_duration_secs_f64` 解析器解析——与调度器适配器同一个——其语法为 `[D-]HH:MM:SS`、`HH:MM:SS`、`MM:SS` 或裸秒数，秒字段可带小数尾（`00:00:04.500` → `4.5`；空串、`UNLIMITED` 和 `INVALID` 视为未知）。集群计费记录（`TerminalRecord` / 检查点 `cpu_seconds`）将同一语法截断为整秒；此 `--acct` 对账保留小数。`MaxRSS` 使用与调度器适配器相同的语法（共享 `oxo_flow_core::backend::cluster::parse_rss_bytes` 解析器）：`K`/`KB`、`M`/`MB`、`G`/`GB`、`T`/`TB` 后缀（不区分大小写、以 1024 为底）、尾部 `n` 表示 SLURM 每节点限定符，裸数字表示千字节。`c` 后缀按位置解读：单位字母后表示 SLURM 每核限定符且单位不变（`512Kc` = 512 KiB，`512Mc` = 512 MiB）；直接跟在数字后表示 SLURM 字节单位（`2048c` = 2,048 字节，即 sacct 为非整 KiB 数值打印的值）。若某存储以 `c` 表示另一含义，会与此解读不一致。数值四舍五入到整 MB，实测低于 1 MiB 的峰值报告为 1 MB——绝不编造零；`0` 是“未报告”哨兵（未知，不是实测零），无论带何后缀。缺少必需列是硬错误——静默丢弃列会伪造完整表格。

### 资源账本（`--resource-ledger`） {#resource-ledger-resource-ledger}

`--resource-ledger` 用规范化、机器可读的核算文档替换渲染报告——模式为 `oxo-flow.resource-ledger/v1`。仅从检查点（及可选原始 `--acct` 导出）构建，绝不来自 AI 或模板数据，因此相同检查点状态始终渲染字节相同的 JSON/CSV。文档以统一规范字段覆盖本地、HPC 和云路径。

```bash
oxo-flow report --run results/experiment1 --resource-ledger -f json -o -
oxo-flow report --run results/experiment1 --resource-ledger -f csv -o ledger.csv
```

`-f json` 为默认；`-f csv`（或 `.csv` 输出扩展名）选择 CSV。其他 `-f` 值为用法错误——账本不是报告格式。`-o -` 写入 stdout；未给 `-o` 时文档也到 stdout（不同于渲染报告，绝不会自动写入 `.oxo-flow/reports/`）。`--resource-ledger` 与报告专用标志（`--ai`、`--plan`、`--failed`、`--r-data`、`--diff`、`--versions-yml`、`--list-sections`、`--list-templates`、`--init-template`）冲突：与其中任一标志同用属于用法错误（退出 `1`），错误会点名冲突标志且不输出账本。`--acct` 核对仅适用于 `-f json`：CSV 无法表示调度器总计、核对或冲突，因此组合为用法错误（退出 `1`），在读取导出前提出——绝不会以静默丢弃比较的干净表格冒充检查已执行。检查点缺失退出 `2`：账本描述已执行运行，因此“无执行记录”是数据源失败，不是空报告。

渲染前命令仍解析工作流文件（显式 `WORKFLOW`、`--run` 或目录发现），因为检查点靠它定位——裸复制的 `checkpoint.json` 若无可解析工作流尚无法渲染。运行目录不再包含工作流时，请传原工作流路径（及 `--checkpoint`）。

#### JSON 模式 {#json-schema}

```json
{
  "schema": "oxo-flow.resource-ledger/v1",
  "run": {
    "workflow": "pipeline.oxoflow",
    "started_at": "2026-11-25T10:00:00Z",
    "finished_at": "2026-11-25T10:12:00Z",
    "totals": {
      "rules_total": 2,
      "rules_executed": 2,
      "wall_time_secs": 750.0,
      "wall_time_secs_complete": true,
      "cpu_seconds": 5700.0,
      "cpu_seconds_complete": false,
      "max_rss_bytes": 1073741824,
      "max_rss_bytes_complete": true,
      "io_read_bytes": 4000000000,
      "io_read_bytes_complete": false,
      "scheduler_wait_secs": 15,
      "scheduler_wait_secs_complete": false
    },
    "sources": [
      {"backend": "local", "tool": "sysinfo"},
      {"backend": "slurm", "tool": "sacct", "raw_fields": {"MaxRSS": "1G"}}
    ]
  },
  "budget": {
    "amount": 10.0,
    "currency": "USD",
    "cpu_second_rate": 0.0001,
    "gb_second_rate": 0.00002,
    "on_unknown": "refuse"
  },
  "cost_accrual": {
    "currency": "USD",
    "limit": 10.0,
    "cpu_seconds": 5700.0,
    "gb_seconds": 772.8,
    "cpu_cost": 0.57,
    "gb_cost": 0.015456,
    "accrued": 0.585456,
    "unknown_rules": [],
    "currency_mismatch": [],
    "method": "cpu_second_rate * cpu_seconds + gb_second_rate * (max_rss_bytes/1e9 * wall_time_secs)",
    "on_unknown": "refuse"
  },
  "rules": [
    {
      "rule": "align",
      "status": "completed",
      "wall_time_secs": 720.5,
      "cpu_seconds": 5700.0,
      "max_rss_bytes": 1073741824,
      "io_read_bytes": 4000000000,
      "scheduler_wait_secs": 15,
      "nodes": 1,
      "cores": 8,
      "source": {
        "backend": "slurm",
        "tool": "sacct",
        "raw_fields": {"MaxRSS": "1G", "TotalCPU": "01:35:00", "NNodes": "1"}
      }
    }
  ]
}
```

未知字段从 JSON 省略（`run.conflicts` 为空时省略；未给原始导出时省略 `run.scheduler_totals`、`run.scheduler_source` 和 `run.reconciliation`）；示例仅展示记录值。`budget` 和 `cost_accrual` 仅在检查点工作流声明 `[resource_budget] max_cost` 表时出现（见下文 [成本累计](#cost-accrual)）。

逐规则字段：`rule`、`status`（`completed`、`failed`、`cancelled`、`timed_out`、`skipped`，中断尝试为 `unknown`）、`wall_time_secs`、`cpu_seconds`、`user_seconds`、`system_seconds`、`max_rss_bytes`、`peak_memory_bytes`、`io_read_bytes`、`io_write_bytes`、`gpu_seconds`、`scheduler_wait_secs`、`nodes`、`cores`、`cost`、`source` 和 `recorded_as`。

#### 未知绝非零 {#unknown-is-never-zero}

每个指标均可选。后端未报告时，JSON 省略字段、CSV 留空——绝不写 `0`，因为那声称有人测量过。`source` 始终存在，说明谁报告了什么：`backend`（执行后端）、`tool`（应答程序）、可选 `version`、可选 `note`（解释缺失）、`raw_fields`——存储自身的原始值，按键排序，供审计转换。检查点从未测量的规则（旧检查点、从未执行的规则）携带 `unknown` source 和说明，而非看似合理的数字。`recorded_as` 标记合成的“输出已最新”完成：规则本次未执行，因此所有指标均缺失——包括先前尝试陈旧记录可能携带的 I/O——source 说明会指出。另一种 `recorded_as` 值 `adopted from <backend> job <id>` 表示从调度器接管的集群完成（见 [`resume`](resume.md)）；其耗时是真实测量，因此会被报告，且除非最新尝试为最新跳过，该规则计入已执行。

检查点跨调用共享，因此账本划定显式调用边界。每次 `run`（本地或集群）开始时，将所有已有尝试记录的规则标记为**本次调用未执行**（`skipped_attempts` 保存在 `rule_runs` 旁而非其中，以保留最后一次真实执行的退出码、命令、尾部和时间）。终止尝试清除标记；跳过重写标记；中途崩溃保留标记（该调用未完成规则）。这覆盖：

- 同一工作目录中全部最新的重跑；
- 本地子集运行（`--target` / `--from-rule`），执行集外保留的完成并未运行；
- 无可提交内容或仅提交子集的集群重跑；
- 被失败阻塞的规则。

此类规则读为 `status: "skipped"`，无指标，source 说明注明原因。无标记时（旧检查点）适用边界前行为：已完成规则读为 completed 并带有记录指标。

基准只描述最新尝试。基准在失败后仍保留（`mark_failed` 为历史保留），合成完成可能留下 `recorded_as` 占位，因此只有最新 `rule_runs` 尝试为 `success`（或记录早于尝试状态，即旧检查点）时，账本才使用基准的耗时/CPU。失败、取消或超时的重新执行渲染其自身记录的起止耗时和 `resource_usage`（CPU、峰值 RSS、I/O、source），并计入 `rules_executed` / `--acct` 执行集，即使先前调用留下合成标记。旧成功的耗时/CPU 绝不描述失败尝试，运行总计只合计当前尝试。终止尝试**未记录**测量且条目属于较早调用时——在生成子进程前失败的重新执行（输出目录创建、环境设置、安全门禁）——该条目替换为显式 unknown/仅 source 记录：CPU、内存、I/O 均缺失并带 source 说明，绝不使用先前尝试数值；`cpu_second_rate`/`gb_second_rate` 预算将该指标视为未知，而非按陈旧值计价。当前调用已记录的测量即使后续记账步骤（检查点重入、`output_pattern` 发现）使规则失败也会保留：工作确实已执行并在本次运行中观测到。

没有受支持后端报告 GPU 秒数、用户/系统 CPU 拆分、控制平面峰值内存指标或价格，因此 `gpu_seconds`、`user_seconds`、`system_seconds`、`peak_memory_bytes` 和逐规则 `cost` 始终缺失。模式预留其形态，绝不编造金额或币种。**声明**费率是另一回事：工作流设置 `[resource_budget] max_cost` 时，账本使用操作者自己的费率从记录指标推导**累计**金额（见 [成本累计](#cost-accrual)）——这是运行自身声明按自身测量计价，不是供应商账单。

#### 可加和与峰值 {#additive-vs-peak}

`wall_time_secs`、`cpu_seconds`、`io_read_bytes`、`io_write_bytes` 和 `scheduler_wait_secs` 跨规则求和。内存是**峰值**：规则 `max_rss_bytes` 是观测到的最大驻留集，运行总计取各规则最大值——峰值相加会重复计算相同字节。`rules_total` 计算检查点提到的每条规则；`rules_executed` 计算本次实际运行的规则——合成“输出已最新”完成和最新尝试为最新跳过的规则排除在外（属于完成记账，不是执行）。`*_complete` 标志表示是否每条执行规则都报告了该指标，因此部分和绝不会冒充完整和。

#### 成本累计 {#cost-accrual}

检查点工作流声明 `[resource_budget] max_cost` 表时，账本按操作者声明费率对自身记录指标计价，并向 JSON 文档增加两个对象（向 CSV 增加列组——见 [CSV 格式](#csv-format)）：

- `budget` 复述声明：`amount`、`currency`、`cpu_second_rate` 和/或 `gb_second_rate`（只回显实际声明的费率），以及 `on_unknown`——**生效**策略；工作流未设置时解析为默认值 `"refuse"`，因此账本与规划期（`dry-run`/`validate`）的 `budget` 对象报告同一份声明。
- `cost_accrual` 是推导结果：`currency`、`limit`（即 `amount`）、合计 `cpu_seconds` 和 `gb_seconds`、分费率贡献 `cpu_cost`/`gb_cost`、总计 `accrued`、`unknown_rules`——已执行规则中配置费率所需指标未报告者的名称、`currency_mismatch`——自身报告 `cost.currency` 与预算币种不一致的已执行规则（始终失败关闭，绝不换算）——`method`（稳定字符串，指明使用的费率）和 `on_unknown`。未配置 `cpu_second_rate` 时 `cpu_seconds` 保持 `0.0`，未配置 `gb_second_rate` 时 `gb_seconds` 保持 `0.0`：该指标只服务于已配置的费率，因此这里的 `0.0` 表示“未计价”，绝非实测零。

累计公式严格为：

```text
accrued = cpu_second_rate * sum(rule.cpu_seconds)
        + gb_second_rate   * sum(max_rss_bytes/1e9 * wall_time_secs)
```

`gb_seconds` 需要每条执行规则的 `max_rss_bytes` 和 `wall_time_secs`；`cpu_seconds` 需要 CPU 指标。合计 `cpu_seconds` 和 `gb_seconds` 只覆盖报告了该指标的执行规则，因此只要 `unknown_rules` 非空它们就是部分和——绝不可视为完整。**未知绝非零：** 配置费率依赖的指标被某条执行规则漏报时，`accrued` 为 `null`（绝非 `0`），该费率的贡献（`cpu_cost` 或 `gb_cost`）在 `cost_accrual` 中省略（运行摘要中渲染为 `null`），绝不给出由部分和推导的数字，`unknown_rules` 列出问题规则——账本报告无法界定的剩余量，而非虚构数字。`currency` 仅作相等比较；预算与规则自身报告成本币种不匹配时失败关闭，绝不换算。没有 `resource_usage` 的旧检查点完全没有实测指标，因此累计未知，`unknown_rules` 列出每条执行规则。

#### 逐后端来源 {#per-backend-sources}

| 后端 | 工具 | 报告字段 | 设计上未知 |
|---|---|---|---|
| local | `sysinfo` + Linux `/proc/<pid>/io` | 耗时、CPU 秒数、峰值 RSS 字节（对规则进程子树采样），Linux I/O 字节（每 200 ms tick，包括成功尝试） | 调度等待、节点、核数、GPU；非 Linux I/O；内核回写可能低估 `write_bytes` |
| SLURM | `sacct` | `ElapsedRaw`/`Elapsed`、`MaxRSS`、`TotalCPU`、`Submit`→`Start` 等待、`AllocCPUS`、`NNodes`、`AveDiskRead`/`AveDiskWrite` | 存储省略的字段（各自保持缺失） |
| PBS | `qstat -x` | `resources_used.walltime`、`.mem`、`.cput` | 调度等待、I/O、分配 |
| SGE | `qacct` | `ru_wallclock`、`ru_maxrss`、`cpu` | 调度等待、I/O、分配 |
| LSF | `bacct` | 仅终止状态（source 说明注明） | 耗时、内存、CPU、I/O、等待 |
| 无 `slurmdbd` 的 SLURM | `scontrol` | `JobState`、`ExitCode` | 所有测量 |
| Kubernetes / AWS Batch / GCP Batch / Tencent Batch | — | 无（此适配器无计费 API） | 所有测量；source 说明指明后端 |

`MaxRSS` 和 `TotalCPU` 来自 SLURM 记录它们的 step 行；报告值取作业各行最大值（分配行和 `.batch` 行描述同一工作，求和会重复计算）。内存数值按位置接受 SLURM 限定符：`512Mn`/`512Kc`/`512Mc` 保留前导单位（每节点/每核），裸 `<number>c` 是字节单位，纯 `<number>` 是千字节；带任何后缀的零表示未知。存储以另一含义输出 `c` 时超出此映射（见上述 `--acct` 语法）。`AveDiskRead`/`AveDiskWrite` 是每任务平均值；引擎每作业提交一个任务，因此平均值就是规则总量。

#### 与 `--acct` 核对 {#reconciliation-with-acct}

向账本运行传入 `--acct <CSV>` 会将该导出视为核对的原始调度器侧。要求 `-f json`（默认）：`-f csv` 与 `--acct` 组合为用法错误（退出 `1`），在读取文件前提出，因为 CSV 界面没有调度器总计、核对或冲突列——静默丢弃比较会把未执行的检查呈现为干净表格。行首先**缩减为本次实际执行的规则**——整个账户导出（`sacct -a`）可能含无关作业，它们被忽略，不能膨胀原始侧。说明将其报告为**未匹配到执行规则**的作业名（不是“未执行”：站点可能截断作业名，或数组元素共享基础名），并在 `run.scheduler_source.note` 中给出数量和最多五个名称。剩余合并记录（每条执行规则一条，最新尝试按作业行聚合）求和为 `run.scheduler_totals`（形态同 `run.totals`），再与检查点逐规则和比较。

原始侧始终在 `run.scheduler_source` 携带自身来源（后端、工具、版本/说明/原始字段），其出现条件与 `run.scheduler_totals` 完全一致。`run.reconciliation` 记录比较实际做了什么：`covered_rules`、`compared_metrics`、`skipped_metrics`（各带原因，如一侧不完整或覆盖缺口）以及人类 `note`——因此可区分比较一致与根本未比较。

超出容差的差异——较大值的 5%，时间最低 1 秒、内存最低 1 MiB——列在 `run.conflicts` 下，同时注明两个数值和两个来源；账本报告差异而不选胜者。只有两侧完整且导出覆盖每条执行规则时才比较指标：覆盖缺口不是数值冲突。sacct 的裸 `MaxRSS=0` 是 SLURM“未报告”哨兵，按未知处理（绝非实测零），与核心解析器一致。

#### CSV 格式 {#csv-format}

每条规则一行，另加 `TOTAL` 行。列名稳定：

```text
record_type,rule,status,wall_time_secs,cpu_seconds,user_seconds,system_seconds,
max_rss_bytes,peak_memory_bytes,io_read_bytes,io_write_bytes,
scheduler_wait_secs,nodes,cores,gpu_seconds,cost_amount,cost_currency,
cost_method,source_backend,source_tool,source_version,source_note,
source_raw_fields,recorded_as,budget_amount,budget_currency,accrued_cost,
cost_unknown_rules,incomplete_metrics
```

四个成本预算列（`budget_amount,budget_currency,accrued_cost,cost_unknown_rules`）位于 `recorded_as` 与 `incomplete_metrics` 之间。与其他运行级字段一样，它们在 `TOTAL` 行填写、逐规则行为空。除非工作流声明 `[resource_budget] max_cost` 表，否则为空。无法计算累计时 `accrued_cost` 为空（JSON `accrued` 为 `null`；见 [成本累计](#cost-accrual)），`cost_unknown_rules` 是问题规则名的紧凑列表。无 `max_cost` 的工作流仍输出相同列，四列全空。

未知值留空。秒保留毫秒精度（`10.000`）；字节为整数。保留指标列（`user_seconds`、`system_seconds`、`peak_memory_bytes`）镜像 JSON 模式，在后端报告前保持为空——现在携带它们，可避免未来测量只能被 JSON 使用方读取。`source_raw_fields` 是 JSON 携带的同一按键排序调度器字段映射，序列化为一个带引号单元格内的紧凑 JSON（source 未记录时为空）。`TOTAL` 行的规则专用列为空，并在 `incomplete_metrics` 中列出部分报告的指标（与 JSON `*_complete` 标志信息相同）。

### Benchmarks CPU 列 {#benchmarks-cpu-column}

**本地**运行的 **Benchmarks** 表 CPU 列显示**采样** CPU 秒数：执行器采样器每 200 ms 对规则子树中每个进程的累计 CPU 时间求和——规则自身进程（其线程已计入该进程时间）加子进程（shell 的实际工作通常在子进程）。峰值内存对同一子树采用相同采样方式；每个进程只计一次，不单独合计线程。

**集群**运行的两列均来自调度器计费存储，在每作业结算时读取一次，覆盖作业所有步骤。

`-` 表示两个来源都未报告数值：采样器从未观测到的极短本地规则、LSF、计费行从未出现的集群作业，或采样出现前写入的旧检查点。

### 领域自动检测 {#domain-auto-detection}

工作流领域（DNA-seq、RNA-seq、表观基因组学）从命令引用的工具检测，并显示在报告工作流信息中。DNA 工具信号（GATK/Picard/变异检测器）优先于 RNA 比对工具信号，因为变异检测流水线可合理包含 `STAR`/`featureCounts` 规则。`clinical` 绝不从命令推断——只能通过显式配置启用。

---

## 注意事项 {#notes}

- 未指定 `--output` 时，报告写入 stdout（stderr 承载诊断和 `--ai` 解读——stdout 保持管道安全：`oxo-flow report wf.oxoflow -f json | jq .` 可用）。例外：自动发现的运行（零参数或 `--run`）写入 `.oxo-flow/reports/report-<UTC timestamp>.<ext>`——扩展名跟随请求格式（`-f md` → `.md`、`-f json` → `.json`、`-f pdf` → `.pdf`，否则 `.html`），因此默认位置可预测，文件绝不会伪装成 HTML
- `report` 不实现全局 `--json` 开关；用 `-f json` 选择 JSON 文档（账本同理，用 `--resource-ledger -f json`）。传入 `--json` 会被拒绝并给出用法错误，指明正确拼写，而非静默忽略
- HTML 报告是自包含单文件：内嵌 CSS、深色模式、打印样式、语义化地标，以及经过 HTML 转义的用户内容（规则名、命令、路径可安全打开和分享）
- `--ai` 将解读作为 AI 生成报告部分纳入（带模型名称和“依赖前请审查”说明）；未配置 AI 提供方时降级为标准报告并警告
- `--no-timestamps` / `--ci` 控制生成时间戳；`--ci` 遵循 `SOURCE_DATE_EPOCH` 以支持可复现构建
- PDF 输出使用 `wkhtmltopdf` 转换（上游已归档；二进制缺失时降级为可打印 HTML）：`brew install wkhtmltopdf`（macOS）或 `apt install wkhtmltopdf`（Linux）

!!! info "中文翻译说明"
    本页由 coding agent 直接依据英文原文逐页翻译；命令、代码、路径和诊断标识符保持不变。如语义存在疑问，请以英文原文为准；欢迎提交术语或译文修正。

    [阅读英文原文](https://oxo-flow-docs.invalid/latest/commands/report/)
