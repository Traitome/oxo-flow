# `oxo-flow debug` {#oxo-flow-debug}

!!! info "中文翻译说明"
    本页由 coding agent 直接依据英文原文逐页翻译；命令、代码、路径和诊断标识符保持不变。如语义存在疑问，请以英文原文为准；欢迎提交术语或译文修正。

    [阅读英文原文](https://oxo-flow-docs.invalid/latest/commands/debug/)

调试工作流时显示每条规则完全解析后的 shell 或 script 命令、输出和依赖关系。适合用来验证模板变量是否已被正确替换。

---

## 用法 {#usage}

```
oxo-flow debug [OPTIONS] <WORKFLOW>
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
| `--rule <RULE_NAME>` | `-r` | 仅显示此规则的展开命令 |
| `--ai` | — | 启用 AI 驱动的命令解释 |
| `--verbose` | `-v` | 启用调试级别日志记录（全局） |
| `--quiet` | — | 抑制信息性输出——省略版本横幅和每条规则的调试列表；错误和警告不受影响（全局） |
| `--no-color` | — | 禁用彩色输出，同时遵循 `NO_COLOR` 环境变量（全局） |

---

## 示例 {#examples}

### 调试工作流中的所有规则 {#debug-all-rules-in-a-workflow}

```bash
oxo-flow debug pipeline.oxoflow
```

### 调试特定规则 {#debug-a-specific-rule}

```bash
oxo-flow debug pipeline.oxoflow -r bwa_align
```

`-r` 值既可以匹配工作流文件中声明的规则名称（即 `lint`/`validate` 打印的模板名称），也可以匹配完整展开的实例名称。通配符规则的模板名称会解析为其所有实例。

---

## 输出 {#output}

对于每条规则，调试命令会显示：

- **规则名称**和描述（当规则声明了描述时）
- **输出**（通配符模式已展开）
- **Shell（已展开）**——完全解析后的 shell 命令
- **Script（已展开）**——使用 `script =` 声明的规则的完全解析 script 命令（已应用解释器覆盖与 `[workflow.interpreter_map]`，与执行器构建的命令一致）
- **依赖关系**——必须先运行的其他规则

```
oxo-flow v0.39.0 — Rust-native bioinformatics pipeline engine
Debug: Debugging 3 rules
── Rule: transform ──
  Outputs: ["data/filtered.csv"]
  Shell (expanded): head -1 data/raw.csv > data/filtered.csv
awk -F',' 'NR>1 && $3 > 500' data/raw.csv >> data/filtered.csv

  Dependencies: ["generate_data"]
```

所有输出（包括版本横幅）都会发送到 stderr；横幅仅在交互式终端上显示，并会被 `--quiet` 抑制。

---

## 注意事项 {#notes}

- 调试命令不会执行任何 shell 命令
- 诸如 `{input}`、`{output}` 和 `{threads}` 之类的模板变量会在展开视图中被替换
- 同时声明 `shell` 和 `script` 的规则会同时显示两行，shell 在前；展开后的 script 命令保留作者所写的工作目录相对路径（执行器在执行时将其锚定到运行工作目录）
- 通配符规则在显示前会按样本展开：规则名称会获得 `_<group>_<sample>` 后缀（对于配对/分散规则则为 `_<pair_id>`；例如 `bwa_mem2_align_cohort_NA12878`），并且通配符占位符会被替换为具体值
- 使用 `--rule` 时，两种名称都有效：工作流文件中声明的模板名称（`bwa_mem2_align`，即 `lint` 和 `validate` 打印的名称）会显示该模板的每个展开实例；完整展开的实例名称（`bwa_mem2_align_cohort_NA12878`）则只显示那一个实例。与任何规则都不匹配的拼写错误名称会在失败前提示最接近的规则名称（编辑距离上限为 3，并排序）。这与引擎的未知键检查采用同一个共享启发式，因此 CLI 和引擎对“最接近”的解释始终一致
- 在运行工作流之前，使用此命令验证变量替换
