# 01 — Hello World {#01-hello-world}





!!! info "中文翻译说明"
    本页由 coding agent 直接依据英文原文逐页翻译；命令、代码、路径和诊断标识符保持不变。如语义存在疑问，请以英文原文为准；欢迎提交术语或译文修正。

    [阅读英文原文](https://traitome.github.io/oxo-flow/latest/gallery/hello-world/)

最简单的 oxo-flow 工作流：由一条规则向文件写入问候语。

!!! info "涵盖的概念"
    - 最小工作流结构（`[workflow]` + `[[rules]]`）
    - 规则中的 shell 命令
    - 输出文件声明

## 工作流定义 {#workflow-definition}

```toml
# examples/gallery/01_hello_world.oxoflow
--8<-- "examples/gallery/01_hello_world.oxoflow"
```

## 关键概念 {#key-concepts}

### 工作流元数据 {#workflow-metadata}

每个 `.oxoflow` 文件都以 `[workflow]` 部分开头，用于声明流水线的身份：

- **`name`** — 工作流的唯一标识符
- **`version`** — 语义版本（建议填写）
- **`description`** — 人类可读的摘要

### 规则 {#rules}

一个 `[[rules]]` 条目定义单个步骤。双方括号（`[[...]]`）表示 TOML 中的表数组，因此可以根据需要定义任意数量的规则。

每条规则都需要：

- **`name`** — 工作流内的唯一标识符
- **`output`** — 此规则生成的文件列表
- **`shell`** — 要执行的命令

!!! note "可以省略 `input` 和 `output`"
    在不适用时，两者都是可选的：
    - 规则不读取文件时（如上面的 `greet`），省略 `input`
    - 仅执行环境准备且不生成文件的规则（如 `mkdir`），省略 `output`
    只要文件在规则之间传递，就应声明它们；DAG 引擎正是据此推断依赖关系。

### 输出替换 {#output-substitution}

执行时，shell 命令中的 `{output[0]}` 会替换为 `output` 数组的第一个元素。这确保命令始终写入声明的输出路径。

所有内置占位符（`{input}`、`{output}`、`{threads}`、`{memory}`、`{config.x}` 等）均列在[通配符参考](../reference/wildcards.md#built-in-placeholders)中。

## 运行工作流 {#running-the-workflow}

### 校验 {#validate}

```bash
$ oxo-flow validate examples/gallery/01_hello_world.oxoflow
✓ examples/gallery/01_hello_world.oxoflow — 1 rule, 0 dependencies
```

### 预演 {#dry-run}

```bash
$ oxo-flow dry-run examples/gallery/01_hello_world.oxoflow
oxo-flow v0.37.0 — Rust-native bioinformatics pipeline engine
Plan: would run: 1 | skip: 0 | completed: 0 (DAG size: 1)
  1. greet
     threads=1
     outputs: ["hello.txt"]
     command: echo 'Hello from oxo-flow!' > hello.txt

Summary: 1 rules, total 1 threads declared, max 1 threads/rule

To execute:  oxo-flow run examples/gallery/01_hello_world.oxoflow -j 1
```

### 执行 {#execute}

```bash
$ oxo-flow run examples/gallery/01_hello_world.oxoflow
Running: greet
  ✓ greet (0.0s)

Done: 1 succeeded, 0 skipped, 0 failed
✓ 1 output files verified (21B total)
```

### DAG 可视化 {#dag-visualization}

由于只有一条规则，DAG 非常简单。默认的 `graph` 输出是基于层级的 ASCII 树；使用 `-f dot` 可导出 Graphviz DOT 格式：

```bash
$ oxo-flow graph -f dot examples/gallery/01_hello_world.oxoflow
oxo-flow v0.37.0 — Rust-native bioinformatics pipeline engine
digraph {
    0 [ label = "greet"]
}
```

## 接下来 {#whats-next}

继续阅读[文件流水线](file-pipeline.md)，了解多条规则如何通过输入/输出依赖串联起来。
