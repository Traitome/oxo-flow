# `oxo-flow format` {#oxo-flow-format}

!!! info "中文翻译说明"
    本页由 coding agent 直接依据英文原文逐页翻译；命令、代码、路径和诊断标识符保持不变。如语义存在疑问，请以英文原文为准；欢迎提交术语或译文修正。

    [阅读英文原文](https://oxo-flow-docs.invalid/latest/commands/format/)

将 `.oxoflow` 文件重新格式化为规范的 TOML 形式（默认原地修改）。

---

## 用法 {#usage}

```
oxo-flow format [OPTIONS] <WORKFLOW>
```

---

## 参数 {#arguments}

| 参数 | 描述 |
|---|---|
| `<WORKFLOW>` | `.oxoflow` 工作流文件的路径 |

---

## 选项 {#options}

| 选项 | 短选项 | 默认值 | 描述 |
|---|---|---|---|
| `--output` | `-o` | 原地 | 将格式化后的输出写入此路径，而不是重写输入文件 |
| `--check` | — | — | 检查文件是否已格式化（若未格式化则以非零状态退出） |
| `--verbose` | `-v` | — | 启用详细（调试级别）日志记录 |
| `--quiet` | — | — | 抑制信息性输出——省略版本横幅；`Formatted workflow written to …` 确认信息、错误和警告不受影响（已验证：输出与 `--quiet` 逐字节相同） |
| `--no-color` | — | — | 禁用彩色输出 |

> 此命令**不支持**全局 `--json` 标志——传入该标志会快速失败，而不是被静默忽略。机器可读输出可从 [`init`](init.md#options) 中列出的命令获取，即规范的 `--json` 支持列表（CLI 从单一注册表生成该列表，因此不会发生漂移）。

---

## 示例 {#examples}

### 原地格式化 {#format-in-place}

```bash
oxo-flow format pipeline.oxoflow
```

### 将格式化输出保存到新文件（输入文件保持不变） {#save-formatted-output-to-a-new-file-input-untouched}

```bash
oxo-flow format pipeline.oxoflow -o formatted.oxoflow
```

### 在 CI 中检查格式 {#check-formatting-in-ci}

```bash
oxo-flow format pipeline.oxoflow --check
```

---

## 输出 {#output}

```
[[rules]]
name = "step1"
input = ["input.txt"]
output = ["output.txt"]
shell = "cat input.txt > output.txt"

[workflow]
name = "my-pipeline"
version = "0.1.0"
```

---

## 说明 {#notes}

- 格式化器确保缩进和键顺序一致：映射型
  节（`[config]`、`[metadata]`、include `params`、……）会以
  **排序后**的键顺序输出，因此同一文件始终格式化为相同的
  字节——这正是 `--check` 所依赖的性质
- 内部解析状态绝不会被输出：声明式 `[config]` 条目
  （`key = { default = …, required = true, sensitive = true, … }`）以声明形式往返，
  并保留全部字段（`default`、`required`、`help`、
  `sensitive`、`type`、`choices`、`range`、`must_exist`）——绝不会作为
  `[config_meta]` 节输出。标量默认值会规范化为字符串，因此源文件写
  `default = 4` 的条目在格式化后为 `default = "4"`。
  因此 `sensitive = true`、`required` 等校验在格式化往返后仍然生效。
  格式化器以 `[config.<key>]` 子表形式输出的键与内联表在 TOML 上等价，
  重新解析后得到相同的声明
- 引擎注入的键**不会**被输出——它们在每次解析时都会重新派生，因此
  将它们排除在外正是使 `format` 与 `format --check` 收敛的原因：
  扇出列表 `samples_list`、`samples_<group>`、`pairs_list`、
  `paired_pairs_list`、`paired_pairs_count`，以及引用派生键
  `config.<name>`（`[[references]]` 的 `output` 与 `reference_dir` 派生路径）。
  从 `metadata_file` 加载的行同样不会被输出——仅保留内联的
  `[metadata.<id>]` 行。用户声明的值（例如手写的 `samples_list = "manual"`）会逐字保留
- 建议在 CI/CD 流水线中使用 `--check`，以强制保持风格一致
- 文件会根据解析后的配置重新序列化，因此注释不会被保留
