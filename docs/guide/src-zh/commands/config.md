# `oxo-flow config` {#oxo-flow-config}





!!! info "中文翻译说明"
    本页由 coding agent 直接依据英文原文逐页翻译；命令、代码、路径和诊断标识符保持不变。如语义存在疑问，请以英文原文为准；欢迎提交术语或译文修正。

    [阅读英文原文](https://traitome.github.io/oxo-flow/latest/commands/config/)

检查并管理工作流配置。

---

## 用法 {#usage}

```
oxo-flow config <COMMAND>
```

---

## 操作 {#actions}

| 操作 | 描述 |
|---|---|
| `show` | 显示工作流元数据和配置变量 |
| `stats` | 显示工作流统计信息（规则、依赖关系等） |
| `check` | `stats` 的别名 |
| `get <KEY>` | 获取特定配置变量的值 |

---

## 参数 {#arguments}

| 参数 | 描述 |
|---|---|
| `<WORKFLOW>` | `.oxoflow` 工作流文件的路径 |
| `<KEY>` | 配置变量键（用于 `get`） |

---

## 示例 {#examples}

### 显示配置 {#show-configuration}

```bash
oxo-flow config show pipeline.oxoflow
```

### 显示工作流统计信息 {#show-workflow-statistics}

```bash
oxo-flow config stats pipeline.oxoflow
```

### 获取特定配置值 {#get-a-specific-config-value}

```bash
oxo-flow config get pipeline.oxoflow reference
# Output: "/data/references/GRCh38/genome.fa"
```

该值以其原生 TOML 类型表示形式打印（字符串保留引号，整数不带引号，数组采用方括号形式）。如果未找到该键，命令会报错并以代码 1 退出——脚本可据此进行判断。

---

## 输出 {#output}

```
oxo-flow v0.37.0 — Rust-native bioinformatics pipeline engine
Workflow Configuration:
  Name:    germline-wgs
  Version: 1.0.0
  Desc:    Germline WGS variant calling pipeline

  Config Variables:
    genome = "hg38"
    threads = 16
    adapter = "AGATCGGAAGAG"
```

---

## 理解依赖关系 {#understanding-dependencies}

`config stats` 命令会报告 **dependencies** 计数。以下是解读方式：

| 指标 | 含义 |
|---|---|
| **规则** | 工作流规则总数（DAG 中的节点） |
| **依赖关系** | 规则之间的边总数（DAG 中的连接） |
| **最大深度** | 从起点到终点的最长路径（关键路径长度） |

### 依赖关系计算示例 {#dependency-calculation-example}

一个包含 **5 条规则**和 **5 个依赖关系**的工作流：

```
Rule A ──► Rule B ──► Rule C
     │              │
     └──► Rule D ───► Rule E
```

- 规则 B 有 1 条入边（来自 A）
- 规则 C 有 1 条入边（来自 B）
- 规则 D 有 1 条入边（来自 A）
- 规则 E 有 2 条入边（来自 C 和 D）
- 总边数 = 1 + 1 + 1 + 2 = 5 个依赖关系

**为什么依赖关系数量可能超过规则数量？**

某些规则依赖多个上游输出（例如，合并并行分支结果的合并规则）。每个与另一条规则的输出字符串完全匹配的输入文件都会在 DAG 中创建一条边。除精确匹配外，DAG 构建器还会连接：具体输入与包含通配符的生产者输出（例如，输入 `mapped/A.bam` 匹配生产者输出 `mapped/{sample}.bam`）、glob 输入（`mapped/*.bam`）与 glob 匹配的任何生产者输出，以及目录输入与该目录下的输出——均为尽力而为；未匹配的输入仅被视为源文件。

---

## 注意事项 {#notes}

- `config show` 显示工作流元数据（名称、版本、描述、作者）和配置变量
- `config stats` 提供工作流复杂性的高层概览
- `config get` 以原生 TOML 类型打印该值，并在未找到键时以代码 1 退出（参见[获取特定配置值](#get-a-specific-config-value)）
