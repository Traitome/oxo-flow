# 报告系统 {#reporting-system}





!!! info "中文翻译说明"
    本页由 coding agent 直接依据英文原文逐页翻译；命令、代码、路径和诊断标识符保持不变。如语义存在疑问，请以英文原文为准；欢迎提交术语或译文修正。

    [阅读英文原文](https://traitome.github.io/oxo-flow/latest/reference/reporting-system/)

oxo-flow 包含面向研究的模块化报告生成系统。报告由可组合部分构建为结构化文档；报告本身是审计轨迹锚点（引擎版本、工作流文件 sha256、检查点位置），但不生成临床数据——临床合规部分仅是静态能力声明。

---

## 架构 {#architecture}

```mermaid
graph TD
    Config["WorkflowConfig"] --> Report["Report"]
    Execution["Execution Results"] --> Report
    Report --> HTML["HTML Output"]
    Report --> JSON["JSON Output"]
    Report --> PDF["PDF Output (via wkhtmltopdf)"]
    Templates["Tera Templates"] --> HTML
```

---

## 核心类型 {#core-types}

### Report {#report}

顶层报告容器：

```rust
pub struct Report {
    pub schema_version: u32,                 // = 1
    pub command: String,                     // = "report"
    pub title: String,
    pub generated_at: Option<DateTime<Utc>>, // None under --no-timestamps;
                                             // pinned via SOURCE_DATE_EPOCH/--ci
    pub workflow_name: String,
    pub workflow_version: String,
    pub sections: Vec<ReportSection>,
    pub metadata: BTreeMap<String, String>,
    // Provenance fields (absent for template-only reports / non-git workflows):
    pub checkpoint_path: Option<String>,
    pub workflow_path: Option<String>,
    pub workflow_git_sha: Option<String>,
}
```

### ReportSection {#reportsection}

报告中的一个部分：

```rust
pub struct ReportSection {
    pub title: String,
    pub id: String,
    pub content: ReportContent,
    pub subsections: Vec<ReportSection>,
}
```

### ReportContent {#reportcontent}

部分内容，支持多种格式：

```rust
pub enum ReportContent {
    Text { text: String },
    Markdown { markdown: String },
    Html { html: String },
    Table {
        headers: Vec<String>,
        rows: Vec<Vec<String>>,
    },
    KeyValue { pairs: Vec<(String, String)> },
    Json { data: serde_json::Value },
    Chart {
        title: String,
        labels: Vec<String>,
        values: Vec<f64>,
        unit: String,
    },
    QcStatus {
        metric: String,
        value: String,
        status: String,
        threshold: String,
    },
    QcIndicatorGroup { items: Vec<QcIndicator> },
    Hierarchy {
        name: String,
        value: f64,
        children: Vec<HierarchyNode>,
    },
    ScatterPlot {
        title: String,
        x_label: String,
        y_label: String,
        points: Vec<ScatterPoint>,
    },
}
```

---

## 输出格式 {#output-formats}

### HTML {#html}

内嵌 CSS 的自包含单文件 HTML：

```rust
let html: String = report.to_html();
```

HTML 输出包括：

- 响应式布局
- 根据部分标题生成的目录
- 样式化表格和键值显示
- 打印友好 CSS
- 可访问性地标（skip link、`<main>`、`th scope`）、WCAG-AA 状态颜色和 HTML 转义用户内容（防 XSS）

### JSON {#json}

机器可读结构化输出：

```rust
let json: String = report.to_json()?;
```

JSON 输出镜像报告结构，适用于：

- 下游处理脚本
- 数据库摄入
- API 响应

### PDF {#pdf}

通过 `wkhtmltopdf` 支持 PDF 导出：

```rust
let cmd: String = report.to_pdf_command("report.pdf", vec!["--enable-local-file-access"]);
report.to_pdf(Path::new("report.pdf")).await?;
```

实现将打印优化 HTML 写入临时文件，并对其调用 `wkhtmltopdf --encoding utf-8`。**前置条件**：系统必须单独安装 `wkhtmltopdf`。

CLI 使用：

```bash
oxo-flow report pipeline.oxoflow -f pdf -o report.pdf
```

---

## 生成报告 {#generating-reports}

### 从 CLI {#from-the-cli}

```bash
# HTML to stdout
oxo-flow report pipeline.oxoflow

# HTML to file
oxo-flow report pipeline.oxoflow -o report.html

# JSON to file
oxo-flow report pipeline.oxoflow -f json -o report.json
```

### 编程方式 {#programmatically}

```rust
use oxo_flow_core::report::{Report, ReportSection, ReportContent};

let mut report = Report::new("Pipeline Report", "my-pipeline", "1.0.0");

report.add_section(ReportSection {
    title: "Quality Metrics".to_string(),
    id: "quality".to_string(),
    content: ReportContent::Table {
        headers: vec!["Sample".into(), "Reads".into(), "Quality".into()],
        rows: vec![
            vec!["sample1".into(), "50M".into(), "Q35".into()],
            vec!["sample2".into(), "48M".into(), "Q36".into()],
        ],
    },
    subsections: vec![],
});

let html = report.to_html();
```

---

## 报告配置 {#report-configuration}

在 `.oxoflow` 文件中配置报告：

```toml
[report]
sections = ["universal", "workflow-info", "commands", "failure-diagnosis"]
```

`[report].sections` 按生成器名称过滤包含的部分。可用名称：`universal`、`execution-status`、`failure-diagnosis`、`ai-repair`、`clinical-compliance`、`workflow-info`、`commands`、`file-manifest`、`environment`、`metrics`、`sample-matrix`、`provenance`、`task-summary`、`software-versions`、`rule-captions`、`aggregate-metrics`——可通过 `oxo-flow report WF --list-sections` 在运行时枚举。

过滤器名称是生成器名称；渲染 HTML id 可以不同——`universal` 生成器渲染 `dashboard` 部分，`execution-status` 同时渲染 `execution-status` 和 `benchmarks`。过滤器与渲染 id 是不同命名空间。

### 模板 {#templates}

核心库提供基于 [Tera](https://tera.netlify.app/) 的模板引擎，预加载一个内建模板 `report.html`；自定义模板可通过 `add_template` 注册。CLI `report` 在渲染 **HTML 输出**时应用 `[report].template`：值 `"report.html"` 选择内建模板，其他值视为模板文件路径，先相对于工作流文件目录解析，再相对于当前目录。渲染失败会警告并回退到默认渲染器（`--strict` 下退出 2）。`[report].format` 提供默认输出格式：`report` 未指定 `-f` 且 `-o` 扩展名未指明格式时，使用第一项（`html`、`json`、`md` 或 `pdf`）；额外条目会警告（`--strict` 下失败）。

### 软件版本部分 {#software-versions-section}

`software-versions` 部分以 nf-core 风格表格渲染每条规则**声明的**软件：docker `image:tag`（仓库为独立字段）、模块 `(tool, version)`，以及带 sha256 内容哈希的环境文件（conda/mamba/pixi/venv）。这是*静态声明*——引擎绝不执行任何操作来收集它，因此不记录解析后的运行时包版本，每个条目都会说明。`collect_software_versions` 通过直接调用 `resolve_environment` 镜像其优先级（env_group > rule.environment > defaults.environment）。同一文档可通过 `oxo-flow report --versions-yml PATH` 导出为 YAML（用于 CI diff 的产物；手写发射器、字节稳定、理解引号）。

### 指标协议 {#metrics-protocol}

QC 指标从运行工作目录（检查点记录的工作目录，否则工作流文件目录）下的**真实工具输出文件**解析，而非从模板编造。递归扫描器（每文件上限 1 MiB、深度 8、不跟随符号链接、跳过点目录、顺序确定）按后缀分类文件名，并分派给 `report_metrics` 中七个适配器之一：

- `fastp`（`*.fastp.json`）、`flagstat`（`*.flagstat`、`*.flagstat.txt`）、`STAR`（`*Log.final.out`）、`featureCounts`（`*.summary`）、`bcftools`（`*.bcftools.stats`）、`kraken2`（`*.kraken2.report`、`*.kraken.report`）、`mqc`（`*_mqc.json`——MultiQC 自定义内容；仅解析 JSON 形式，`*_mqc.yml` 文件计为跳过，并在 Scan Notes 中注明）

每个适配器以稳定顺序返回指标；每项指标可携带固定阈值产生的 QC 标志（例如 fastp `q30_rate` Pass ≥ 0.85 / Warn ≥ 0.75，STAR `uniquely_mapped_pct` Pass ≥ 70 / Warn ≥ 60，kraken2 `unclassified_rate` Pass ≤ 20 / Warn ≤ 40），信息性值则为 `None`。匹配模式但解析失败——或完全无法读取（权限、I/O 错误）——的文件计入 Scan Notes 子部分——隐藏缺口的扫描器看起来像完整覆盖。`metrics` 部分和检查点派生的 `sample-matrix` 部分（真实展开实例名称的规则 × 样本成功/失败网格）无数据时均隐藏；仅有缺口的扫描仍显示 Scan Notes。

### 基准诚实性 {#benchmarks-honesty}

Benchmarks 表的 CPU 列报告实际运行规则的来源 CPU 秒数，两者不同：

- **本地运行**报告**采样** CPU 秒——执行器采样器在 200 ms tick 汇总规则子树中每个进程的累计 CPU 时间（进程自身时间已覆盖其所有线程；包括子进程）。峰值内存为同一子树的采样峰值 RSS，每个进程只计一次。这些是存活进程测量，而非调度器分配，因此本文和 `report` 命令参考均记录为采样值，而非精确值。
- **集群运行**报告调度器自身计费存储记录的内容（`sacct`/`qstat -x -f`/`qacct`/`bacct`），在任务结算时读取一次。该数值覆盖任务所有步骤，而非单个采样进程。

`-` 表示两种来源均未报告数字：采样器从未观察到的极短本地规则、LSF（其 `bacct` 列随版本变化太大，无法盲目解析）、计费行从未出现的集群任务，或旧检查点。

## 另请参阅 {#see-also}

- [生成报告操作指南](../how-to/generate-reports.md)——实用指南
- [`report` 命令](../commands/report.md)——CLI 参考
