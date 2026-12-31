# `oxo-flow touch` {#oxo-flow-touch}

!!! info "中文翻译说明"
    本页由 coding agent 直接依据英文原文逐页翻译；命令、代码、路径和诊断标识符保持不变。如语义存在疑问，请以英文原文为准；欢迎提交术语或译文修正。

    [阅读英文原文](https://oxo-flow-docs.invalid/latest/commands/touch/)

将工作流输出标记为最新，而不重新执行规则。

---

## 用法 {#usage}

```
oxo-flow touch [OPTIONS] <WORKFLOW> [OVERRIDES]...
```

---

## 参数 {#arguments}

| 参数 | 说明 |
|---|---|
| `<WORKFLOW>` | `.oxoflow` 工作流文件的路径 |
| `[OVERRIDES]...` | 以尾随位置参数形式直接覆盖配置——与 `run` 接受的形式相同：任意键都支持 `KEY=VALUE` 和 `--KEY=VALUE`；空格形式 `--KEY VALUE` 对 `[config]` 中存在的任意键都有效（包括普通的 `key = "value"` 条目）——不在 `[config]` 中的键会作为未知参数被拒绝。当输出或通配符展开依赖 `{config.*}` 时，需要此参数。命令选项必须放在覆盖参数**之前**：放在覆盖参数之后的 `touch` 选项（如 `--workdir`）或全局选项会报告为错位的选项并给出 `touch` 示例，而仅属于 `run` 的选项会报告 "not supported by touch"。 |

---

## 选项 {#options}

| 选项 | 简写 | 说明 |
|---|---|---|
| `--rule` | `-r` | 要触碰其输出的指定规则 |
| `--workdir <DIR>` | `-d` | 输出所在的工作目录（默认：工作流文件所在目录） |
| `--arg <KEY=VALUE>` | | 配置覆盖（`KEY=VALUE` 或 `--KEY=VALUE`，每次 `--arg` 只接受一个 token；空格分隔的 `--KEY VALUE` 形式是位置参数 `[OVERRIDES]...` 的语法）；可重复，若同一个键同时以位置参数设置，`--arg` 优先。touch 会依据覆盖后的值校验输出路径，与 `[OVERRIDES]...` 位置参数使用相同机制 |
| `--verbose` | `-v` | 启用调试级日志（全局） |
| `--quiet` | — | 抑制信息性输出：不显示版本横幅；逐文件的 `✓` 确认、`Done:` 汇总、错误和警告不受影响（已验证：touch 在 `--quiet` 下仍会打印这些内容）（全局） |
| `--no-color` | — | 禁用彩色输出，同时遵循 `NO_COLOR` 环境变量（全局） |

---

## 示例 {#examples}

### 触碰所有输出 {#touch-all-outputs}

```bash
oxo-flow touch pipeline.oxoflow
```

### 触碰指定规则的输出 {#touch-outputs-of-a-specific-rule}

```bash
oxo-flow touch pipeline.oxoflow -r bwa_align
```

### 触碰路径依赖配置的输出 {#touch-outputs-whose-paths-depend-on-config}

```bash
# Output pattern "{config.out_dir}/x.bam" — resolve against the override,
# exactly as `run` would with the same value
oxo-flow touch pipeline.oxoflow out_dir=results/cohort-A
```

---

## 输出 {#output}

```
oxo-flow v0.39.0 — Rust-native bioinformatics pipeline engine
  ✓ sample1.bam
  ✓ sample1.bam.bai
  ✓ sample2.bam
  ✓ sample2.bam.bai

Done: 4 files touched, 0 wildcard patterns skipped
```

---

## 说明 {#notes}

- 将输出文件的修改时间更新为当前时间
- 如果输出文件不存在，则创建一个空文件
- 当输出由外部生成时，可用于强制引擎跳过规则
- 通配符输出模式（`results/{sample}.bam`）会通过工作流声明的样本/配对域（以及 `--samples` / 配置覆盖）**展开**，并触碰每个具体实例。只有完全无法展开的模式（没有绑定来源或展开错误）才会被跳过，汇总中会报告其数量
- 配置覆盖复用 `run` 的覆盖机制，因此 `touch` 与 `run` 对覆盖含义及解析后输出位置的理解一致
