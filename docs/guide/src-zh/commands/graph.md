# `oxo-flow graph` {#oxo-flow-graph}

!!! info "中文翻译说明"
    本页由 coding agent 直接依据英文原文逐页翻译；命令、代码、路径和诊断标识符保持不变。如语义存在疑问，请以英文原文为准；欢迎提交术语或译文修正。

    [阅读英文原文](https://oxo-flow-docs.invalid/latest/commands/graph/)

输出工作流 DAG 以供可视化。

---

## 用法 {#usage}

```
oxo-flow graph [OPTIONS] <WORKFLOW>
```

---

## 参数 {#arguments}

| 参数 | 说明 |
|---|---|
| `<WORKFLOW>` | `.oxoflow` 工作流文件的路径 |

---

## 选项 {#options}

| 选项 | 短选项 | 说明 |
|---|---|---|
| `--format <FORMAT>` | `-f` | 输出格式：`ascii`（终端）、`dot`（Graphviz）、`dot-clustered`（按层级分组）、`tree`（缩进依赖树）、`mermaid`（Mermaid `graph LR`）、`metro`（nf-metro 地铁图）。默认：`ascii` |
| `--output <FILE>` | `-o` | 将输出保存到文件（适用于生成 dot/svg） |
| `--expanded` | | 显示通配符/样本/分散展开后的 DAG（实际运行时 DAG） |
| `--granularity <LEVEL>` | | `metro` 站点缩放（仅限 metro）：`rule`（每条规则一个站点，默认）、`process`（链式相连的同工具规则折叠为以工具命名的站点——每个分析步骤一个停靠站）、`module`（每个模块分区一个站点——发表/概览层级）。与其他任何格式一起传入都会报错。参见 [Graph 子命令设计](../reference/graph-subcommand.md) |
| `--json` | | 将机器可读的 DAG 文档（节点、边、并行组、关键路径、指标）输出到 stdout——与 Web API 返回的结构相同。与非默认图表格式（`-f dot`/`tree`/`mermaid`/`metro`/`dot-clustered`）或与 `--granularity` 一起使用会被拒绝；默认的 `ascii` 格式可接受。参见 [JSON 输出](#json-output) |
| `--verbose` | `-v` | 启用调试级别日志 |
| `--quiet` | | 已接受；对图输出没有影响（无论如何都会打印 DAG） |
| `--no-color` | | 禁用彩色输出 |

> `graph` 的 JSON 输出是全局 `--json` 标志（参见 [JSON 输出](#json-output)）；与图表格式组合时会快速失败。机器可读输出也可从 [`init`](init.md#options) 中列出的命令获取，这是规范的 `--json` 支持列表（CLI 从单一注册表生成它，因此不会发生漂移）。

---

## 示例 {#examples}

### 将 ASCII 图打印到终端（默认） {#print-ascii-graph-to-terminal-default}

```bash
oxo-flow graph pipeline.oxoflow
```

### 打印 DOT 格式 {#print-dot-format}

```bash
oxo-flow graph pipeline.oxoflow -f dot
```

### 使用 Graphviz 渲染为 PNG {#render-to-png-with-graphviz}

日志输出（横幅、资源警告）会进入 stderr；工作流 DAG
是 stdout 上的唯一内容，因此可以管道传给 Graphviz：

```bash
oxo-flow graph pipeline.oxoflow -f dot | dot -Tpng -o dag.png
```

对于复杂图，先将 DOT 写入文件，再从文件渲染：

```bash
oxo-flow graph -f dot -o graph.dot pipeline.oxoflow
dot -Tpng -o dag.png graph.dot
```

### 将 DOT 保存到文件 {#save-dot-to-file}

```bash
oxo-flow graph pipeline.oxoflow -f dot -o graph.dot
```

### 渲染聚类视图 {#render-clustered-view}

```bash
oxo-flow graph pipeline.oxoflow -f dot-clustered -o clustered.dot
```

### 导出 Mermaid 图 {#export-a-mermaid-diagram}

`mermaid` 输出标准 Mermaid `graph LR`——不含 `%%metro` 指令——因此可直接在 GitHub、VS Code 以及任何 Mermaid 渲染器中渲染：

```bash
oxo-flow graph pipeline.oxoflow -f mermaid -o pipeline.mmd
```

### 导出 nf-metro 地铁图 {#export-an-nf-metro-metro-map}

`metro` 输出 [nf-metro](https://github.com/seqeralabs/nf-metro) 定义——在 Mermaid `graph LR` 基础上扩展了 `%%metro` 线路/分区指令——可渲染为交通图风格的 SVG。规则按其分析阶段分组为彩色“线路”（按规则通过显式 `tags`、模块名前缀或 shell/脚本关键字解析——参见下方的 [阶段分配](#metro-map-nf-metro)）：

```bash
oxo-flow graph pipeline.oxoflow -f metro -o pipeline.mmd
# Render locally (requires nf-metro) or paste the .mmd content into the
# online playground at https://seqeralabs.github.io/nf-metro/latest/playground/
pip install nf-metro
nf-metro render pipeline.mmd -o pipeline.svg
```

`--granularity` 将地铁图缩放为三个层级（面向不同使用者角色的取舍依据参见 [Graph 子命令设计](../reference/graph-subcommand.md)）：

- `rule`（默认）——每条规则是一个站点；这对应运行和调试时的机械事实。
- `process`——由同一工具驱动的链式相连规则折叠为以工具命名的站点（`samtools sort` → `samtools index` → 一个“SAMtools”停靠站）。
- `module`——每个模块分区一个站点；紧凑的发表/概览层级，可将密集端口压缩到已发表地图的尺度。

```bash
# Publication-tier overview (compact module map)
oxo-flow graph pipeline.oxoflow -f metro --granularity module -o overview.mmd
# Tool-level map for reviewing a port against its upstream
oxo-flow graph pipeline.oxoflow -f metro --granularity process -o tools.mmd
```

`--granularity` 仅适用于 metro：与任何其他 `-f` 值一起使用都会被拒绝
（在工作流解析之前），因此缩放设置绝不会被静默
忽略。省略 `-f` 而只使用 `--granularity` 时，后者会以相同错误失败——请显式传入 `-f metro`。

`module` 层级需要模块结构才能分组：`module::` 规则
前缀或 `[[include]]` 模块。对于两者都没有的工作流，每条规则
都会落入同一个阶段分区，地图会坍缩为单个站点
且边数为零，因此命令会回退到 `process` 粒度，并在 stderr 上说明，
而不是静默丢失拓扑。

### 查看展开后的运行时 DAG {#view-the-expanded-runtime-dag}

默认情况下，`graph` 显示模板 DAG——每个 `[[rules]]` 块一个节点，并包含所有声明的数据流边（`input` 路径和 `expand_inputs` 模式均如此）。使用 `--expanded` 可显示经过通配符、样本和分散展开后的实际运行时 DAG：每个生成的任务都会成为自己的节点（规则名会获得 `_<group>_<sample>` 或 `_<pair_id>` 后缀）。多数画廊页面绘制模板 DAG；那三个在正文中说明其图示展示展开运行时 DAG 的页面（`parallel-samples`、`scatter-gather`、`transform-operator`）绘制展开视图。教程概览图（`first-workflow`、`variant-calling`）同样展示模板 DAG——每条规则一个方框。

```bash
oxo-flow graph pipeline.oxoflow --expanded
```

例如，一个包含三个样本的 `cohort` 样本组工作流，其模板 DAG 显示为 12 条规则，而展开视图显示 22 条规则——每个（规则，样本）任务一条：

```
┌────────────────────────────────────────────────┐
│  Workflow DAG: 22 rules, 23 dependencies       │
│  Depth: 12, Width: 3, Critical path: 12 steps  │
└────────────────────────────────────────────────┘

Level 0 (parallel: 3 rules)
┌─── fastp_qc_cohort_NA12878
│─── fastp_qc_cohort_NA12879
└─── fastp_qc_cohort_NA12880
     │
     ▼
Level 1 (parallel: 3 rules)
┌─── bwa_mem2_align_cohort_NA12878 [depends: fastp_qc_cohort_NA12878]
│─── bwa_mem2_align_cohort_NA12879 [depends: fastp_qc_cohort_NA12879]
└─── bwa_mem2_align_cohort_NA12880 [depends: fastp_qc_cohort_NA12880]
```

---

## 输出格式 {#output-formats}

### ASCII（默认） {#ascii-default}

```
┌──────────────────────────────────────────────┐
│  Workflow DAG: 3 rules, 2 dependencies       │
│  Depth: 3, Width: 1, Critical path: 3 steps  │
└──────────────────────────────────────────────┘

Level 0 (sequential)
     generate_data
     │
     ▼
Level 1 (sequential)
     transform [depends: generate_data]
     │
     ▼
Level 2 (sequential)
     summarize [depends: transform]

Critical path: generate_data → transform → summarize
```

### DOT {#dot}

```dot
digraph {
    0 [ label = "generate_data"]
    1 [ label = "transform"]
    2 [ label = "summarize"]
    0 -> 1 [ ]
    1 -> 2 [ ]
}
```

`dot-clustered` 格式会添加基于层级的聚类、`rankdir = TB`（从上到下）以及节点/边样式：

```dot
digraph workflow {
  rankdir=TB;
  node [shape=box, style="rounded,filled", fillcolor="#e8f0fe", fontname="Helvetica"];
  edge [color="#666666"];

  subgraph cluster_0 {
    label = "Level 0";
    style = dashed;
    color = "#cccccc";
    "generate_data";
  }

  subgraph cluster_1 {
    label = "Level 1";
    style = dashed;
    color = "#cccccc";
    "transform";
  }

  subgraph cluster_2 {
    label = "Level 2";
    style = dashed;
    color = "#cccccc";
    "summarize";
  }

  "generate_data" -> "transform";
  "transform" -> "summarize";
}
```

### Mermaid {#mermaid}

`mermaid` 格式输出标准 Mermaid `graph LR`——每条规则一个节点，每个依赖关系一条边：

```mermaid
graph LR
    n0["generate_data"]
    n1["transform"]
    n2["summarize"]
    n0 --> n1
    n1 --> n2
```

这可在任何 Mermaid 渲染器（GitHub、VS Code、MkDocs）中直接渲染，无需额外工具。

### 地铁图（nf-metro） {#metro-map-nf-metro}

`metro` 格式输出
[nf-metro](https://github.com/seqeralabs/nf-metro) 定义——在 Mermaid
`graph LR` 基础上扩展了 `%%metro` 指令——可渲染为
交通图风格的 SVG。你可以使用 `nf-metro render`
在本地渲染，或将 `.mmd` 内容粘贴到
[nf-metro 在线演练场](https://seqeralabs.github.io/nf-metro/latest/playground/)
中，无需安装任何东西即可预览：

```mmd
%%metro line: generic | Analysis | #79706E

graph LR
    n0["generate_data"]
    n1["transform"]
    n2["summarize"]
    n0 -->|generic| n1
    n1 -->|generic| n2
```

每条规则都会被分配一个*阶段*，该阶段会成为一条彩色的“地铁线路”，
按优先级顺序通过三个匹配层级外加一个回退来解析：

- **显式**：规则的首个 `tags` 条目（例如 `tags = ["align"]`），
  通过一个小型同义词表进行规范化（`alignment` → `align` 等）。
  未知标签会成为其自己的自定义线路。
- **模块前缀**：规则名中 `::` 之前的部分，当其匹配
  已知阶段前缀时（`fastq_qc::trimgalore` → `qc`，`alignment::bwa_mem` →
  `align`，`variant::gatk_hc` → `variant`，……）。
- **推断**：针对规则的 `shell`/`script`
  命令进行关键字匹配——`fastqc`/`fastp` → QC/修剪，`bwa`/`STAR` → 比对，
  `featureCounts`/`salmon` → 定量，`gatk`/`bcftools call` → 变异，
  `multiqc` → 报告，等等——无匹配时回退到 `generic`。

当存在多个阶段时，站点会按
**模块命名空间**分组到 `subgraph` 分区中（`module::` 前缀，每个模块一个分区——例如
`fastq_qc::trimgalore` 和 `fastq_qc::fastqc` 共享一个“Read QC”分区），
对于没有 `module::` 前缀的规则则回退到阶段。分区的排序
使上游分区先于其使用方——在分区图上运行 Kahn 算法，平局按首次出现顺序——
因此线路可以无环地流经这些分区（仅靠文件顺序在移植的工作流中可能违反数据流）；
跨分区边按 nf-metro 的要求放置在分区之外。
站点标签会去掉 `module::` 前缀。

---

## JSON 输出 {#json-output}

`graph --json` 输出机器可读的 DAG 文档而非图表——其结构与 Web API 的 DAG 端点返回的结构相同，并由相同的核心原语（`WorkflowDag::metrics`、`parallel_groups`、`critical_path`）构建。脚本和 CI 无需运行工作流或调用 API，即可对比拓扑和指标：

```bash
oxo-flow graph pipeline.oxoflow --json
# Diff-friendly, deterministic (nodes/edges sorted), pipe straight into jq:
oxo-flow graph pipeline.oxoflow --json | jq '.metrics.critical_path_length'
oxo-flow graph pipeline.oxoflow --json -o dag.json
```

该文档有五个顶层键：

| 键 | 内容 |
|---|---|
| `nodes` | 每条规则一个条目：`{id, label, color, environment, rule}`（`rule` 是完整序列化规则；节点按 `id` 排序） |
| `edges` | 每个依赖一个条目：`{from, to, kind}`，其中 `kind` 为 `declared`（显式 `depends_on`）或 `file`（推断的输入/输出匹配）；边按 `from`、然后 `to`、然后 `kind` 排序 |
| `parallel_groups` | 按拓扑深度分组的规则——每个内部列表是在该层级可运行的规则 |
| `critical_path` | 最长依赖链，按顺序列出规则名称 |
| `metrics` | `{node_count, edge_count, max_depth, max_width, critical_path_length, parallel_group_count}` |

```json
{
  "nodes": [
    { "id": "generate_data", "label": "generate_data", "color": "#6B7280", "environment": "system", "rule": { "…": "…" } },
    { "id": "transform", "label": "transform", "color": "#6B7280", "environment": "system", "rule": { "…": "…" } }
  ],
  "edges": [
    { "from": "generate_data", "to": "transform", "kind": "file" }
  ],
  "parallel_groups": [["generate_data"], ["transform"]],
  "critical_path": ["generate_data", "transform"],
  "metrics": {
    "node_count": 2,
    "edge_count": 1,
    "max_depth": 2,
    "max_width": 1,
    "critical_path_length": 2,
    "parallel_group_count": 2
  }
}
```

`--json` 输出的是文档而非图表：当请求**非默认**图表格式（`-f dot`/`tree`/`mermaid`/`metro`/`dot-clustered`）或传入 `--granularity`（仅限 metro）时会被拒绝，因为否则其中任一情况都会被静默忽略。默认的 `ascii` 格式可与 `--json` 一同接受——对于 JSON 输出，格式标志不起作用。文档输出到 stdout；人类可读的通知（保存确认）保留在 stderr，而 `-o FILE` 将 JSON 写入文件并保持 stdout 干净。未使用 `--json` 时，图表输出保持不变。

---

## 说明 {#notes}

- 默认输出为 ASCII，便于终端查看
- DOT 格式需要 Graphviz（`dot` 命令）来渲染图像。安装方式：
    - **macOS**：`brew install graphviz`
    - **Linux**：`apt install graphviz` 或 `yum install graphviz`
    - **Conda**：`conda install graphviz`
- 节点表示规则，边表示依赖关系
- `dot-clustered` 格式采用自上而下的布局（`rankdir = TB`）；普通 `dot` 格式不设置方向

### 理解指标 {#understanding-metrics}

头部显示关键工作流指标：

| 指标 | 含义 |
|---|---|
| **规则** | 工作流规则总数（DAG 节点） |
| **依赖** | 连接规则的边总数 |
| **深度** | 关键路径长度（最长链） |
| **宽度** | 最大并行度（同一层级的规则数） |

**依赖计数：** DAG 中的边总数。当一条规则有来自不同上游规则的多个输入文件时，每个输入文件都会创建一条单独的边。例如，合并来自 3 个并行分支输出的合并规则会贡献 3 个依赖。

**边匹配：** 输入通过逐步放宽的匹配过程连接到生产者输出：精确路径匹配、已声明目录前缀、glob、具体路径到模板的正则表达式，最后是按位置的通配符统一——像 `bqsr/{experiment}/{experiment}.bqsr.bam` 这样带通配符的输入会匹配像 `bqsr/{sample}/{sample}.bqsr.bam` 这样的生产者输出，前提是模板除相同位置的通配符*名称*外完全一致（比较前每个 `{...}` 占位符都会替换为 `{}`，这与 `lint` 用于输出冲突检查的规范化相同）。形状不同或任何字面段不同的模板永远不会连接。
