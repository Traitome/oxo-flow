# 快速开始 {#quick-start}

!!! info "中文翻译说明"
    本页由 coding agent 直接依据英文原文逐页翻译；命令、代码、路径和诊断标识符保持不变。如语义存在疑问，请以英文原文为准；欢迎提交术语或译文修正。

    [阅读英文原文](https://oxo-flow-docs.invalid/latest/tutorials/quickstart/)

本快速开始教程带你从零开始，不到五分钟即可运行一条流水线。它假定你已[安装 oxo-flow](./installation.md)。

---

## 1. 初始化项目 {#1-initialize-a-project}

```bash
oxo-flow init my-pipeline
cd my-pipeline
```

```
✓ Created new project at my-pipeline
  my-pipeline/my-pipeline.oxoflow
  my-pipeline/envs/example.yaml
  my-pipeline/scripts/example.sh
  my-pipeline/data/input.txt
  my-pipeline/.gitignore

  Next steps: To run your first workflow:
    cd my-pipeline
    oxo-flow run my-pipeline.oxoflow
```

项目布局如下：

```
my-pipeline/
├── my-pipeline.oxoflow    # Starter workflow (1 rule: hello_world)
├── envs/example.yaml      # Example conda environment spec
├── scripts/example.sh     # Example helper script
├── data/input.txt         # Starting input data
├── results/               # Output directory (empty; created by init)
└── .gitignore             # Bioinformatics-aware ignore file
```

---

## 2. 定义简单工作流 {#2-define-a-simple-workflow}

打开 `my-pipeline.oxoflow` 并替换其内容：

```toml
[workflow]
name = "my-pipeline"
version = "0.1.0"
description = "A simple two-step demo"

[defaults]
threads = 2

[[rules]]
name = "create_data"
input = []
output = ["data/greeting.txt"]
shell = "echo 'Hello from oxo-flow!' > data/greeting.txt"

[[rules]]
name = "transform"
input = ["data/greeting.txt"]
output = ["results/uppercase.txt"]
shell = "tr '[:lower:]' '[:upper:]' < data/greeting.txt > results/uppercase.txt"
```

此工作流有两条规则：

1. **create_data** —— 写入文本文件（不需要输入文件）
2. **transform** —— 将文件转为大写（依赖 `create_data` 的输出）

由于 `transform` 的输入与 `create_data` 的输出匹配，oxo-flow 自动推断该依赖。

这份手写版本遵循教学顺序（`[workflow]` 在首位）。`oxo-flow format` 输出的是规范形式——各节按字母顺序排序（`[[rules]]` 位于 `[workflow]` 之前）且注释被丢弃——因此在你格式化一次之前，`oxo-flow format --check` 会报告该文件需要格式化（见 [`format`](../commands/format.md#check-formatting-in-ci)）。

!!! tip "输出目录自动创建"
    oxo-flow 会在运行规则前为每个声明的 `output` 创建父目录——shell 命令中无需 `mkdir -p`。如果 `data/` 和 `results/` 目录缺失，引擎会自动创建它们。

---

## 3. 验证 {#3-validate}

```bash
oxo-flow validate my-pipeline.oxoflow
```

```
✓ my-pipeline.oxoflow — 2 rules, 1 dependency
```

!!! warning "以警告为准，而不是退出码"

    `validate` 即使发出警告也会退出 `0`。输入文件缺失、`sample_pattern` 未匹配任何文件，或 `{sample}` 通配符没有声明样本来源（没有 `sample_pattern`、`[[sample_groups]]` 或 `[[pairs]]`）—— 它们都是 `✓` 行下方的警告，而非错误。例如，向 `transform` 添加一条没有任何规则生成的输入文件（`raw/sample1_R1.fastq.gz`）会打印：

    ```
    ✓ my-pipeline.oxoflow — 2 rules, 1 dependency

      ⚠ Warning: The following input files do not exist:
        - raw/sample1_R1.fastq.gz
    ```

    `✓ ... — N rules, M dependencies` 行只说明工作流*解析成功*。请认真阅读警告，并以 `run` 作为门禁：当规则输入缺失或通配符无法绑定时，它会非零退出。

---

## 4. 试运行 {#4-dry-run}

预览执行计划而不运行任何内容：

```bash
oxo-flow dry-run my-pipeline.oxoflow
```

```
Info: Using workflow file: my-pipeline.oxoflow
⚠ no checkpoint at ./.oxo-flow/checkpoint.json — treating every rule as never completed
Plan: would run: 2 | skip: 0 | completed: 0 (DAG size: 2)
  1. create_data  [run: never completed]
     threads=2
     outputs: ["data/greeting.txt"]
     command: echo 'Hello from oxo-flow!' > data/greeting.txt
  2. transform  [run: never completed]
     threads=2
     outputs: ["results/uppercase.txt"]
     command: tr '[:lower:]' '[:upper:]' < data/greeting.txt > results/uppercase.txt

Summary: 2 rules, total 4 threads declared, max 2 threads/rule

To execute:  oxo-flow run my-pipeline.oxoflow -j 1
```

??? note "横幅仅在 TTY 显示"
    在交互式终端上，`dry-run`、`run` 和 `graph` 会先打印两行横幅：`oxo-flow v0.38.1 — Rust-native bioinformatics pipeline engine` 和仓库地址 `https://github.com/Traitome/oxo-flow`。当 stderr 被重定向（管道、CI、日志捕获）时，这两行都会被抑制——运行日志头和 `--version` 仍携带版本来源——因此本页从重定向输出复制的记录不会显示它们。

??? note "如何阅读执行计划"
    - `Info: Using workflow file: …` 指明正在规划的工作流。
    - 在工作流运行过一次之前，会出现 `⚠ no checkpoint at ./.oxo-flow/checkpoint.json …`。运行之后，同一位置会显示 `Checkpoint: ./.oxo-flow/checkpoint.json (modified …)`，已完成的规则标记为 `[skip: up to date]`。
    - `[run: never completed]` 标记检查点中没有完成记录的规则。
    - `To execute:` 打印针对本机上此工作流建议的 `-j` 值的运行命令。

---

## 5. 执行 {#5-execute}

```bash
oxo-flow run my-pipeline.oxoflow
```

```
Info: Using workflow file: my-pipeline.oxoflow
DAG: 2 rules in dependency order
  1. create_data
  2. transform
  Running: create_data
  ✓ create_data (0.0s)
  Running: transform
  ✓ transform (0.0s)

Done: 2 succeeded, 0 skipped, 0 failed
✓ Report snapshot: …/.oxo-flow/reports/report-20261224-130925.json
✓ 2 output files verified (42B total)
```

??? note "进度行取决于输出流"
    当 stderr **不是**交互式终端时，会打印 `Running:` / `✓` 进度行；在 TTY 中则由动画进度条取代它们。`Done:` 之后的 `✓ Report snapshot:` 行每次运行都会打印，并指明写入工作目录下 `.oxo-flow/reports/` 的 JSON 快照（参见[运行输出与日志](../commands/run.md#report-snapshots)）。`✓ N output files verified (XB total)` 是对已声明输出的输出清单检查。INFO 级跟踪行（工作流启动、JSON 事件）为便于阅读已在此省略。

---

## 6. 检查结果 {#6-check-the-results}

你已经在 `my-pipeline/` 内（第 1 步已进入该目录），因此直接读取输出即可：

```bash
cat results/uppercase.txt
# HELLO FROM OXO-FLOW!
```

!!! success "需要验证什么"
    运行第一个工作流后，检查以下内容以确认成功：

    1. **输出文件存在**：`ls results/` 显示 `uppercase.txt`
    2. **内容正确**：文件包含 `HELLO FROM OXO-FLOW!`
    3. **运行已记录**：`Done:` 报告 `0 failed`，运行日志位于 `.oxo-flow/logs/oxo-flow.log`

    如果输出不符合预期，参见[故障排除指南](../how-to/troubleshooting.md)。

---

## 7. 可视化 DAG {#7-visualize-the-dag}

oxo-flow 提供多种方式可视化工作流结构。

### 终端视图（默认） {#terminal-view-default}

默认 `graph` 命令直接在终端打印风格化的 ASCII 或树形表示：

```bash
oxo-flow graph my-pipeline.oxoflow
```

```text
┌──────────────────────────────────────────────┐
│  Workflow DAG: 2 rules, 1 dependency         │
│  Depth: 2, Width: 1, Critical path: 2 steps  │
└──────────────────────────────────────────────┘

Level 0 (sequential)
     create_data
     │
     ▼
Level 1 (sequential)
     transform [depends: create_data]

Critical path: create_data → transform
```

### Graphviz（DOT）导出 {#graphviz-dot-export}

对于复杂流水线，可导出 Graphviz DOT 格式以获得高分辨率渲染：

```bash
oxo-flow graph my-pipeline.oxoflow --format dot
```

```dot
digraph {
    0 [ label = "create_data"]
    1 [ label = "transform"]
    0 -> 1 [ ]
}
```

将 DOT 写入文件，然后如果已安装 Graphviz 就渲染它（macOS：`brew install graphviz`）：

```bash
oxo-flow graph my-pipeline.oxoflow -f dot -o dag.dot
# ✓ Graph saved to dag.dot
dot -Tpng -o dag.png dag.dot
```

---

## 刚刚发生了什么？ {#what-just-happened}

1. oxo-flow 将 `.oxoflow` TOML 解析为经过验证的工作流定义
2. DAG 引擎将 `transform` 的输入与 `create_data` 的输出匹配，并构建该图
3. `run` 按依赖顺序执行规则，创建输出目录并在之后验证已声明的输出
4. `.oxo-flow/` 下的检查点和报告快照记录了本次运行

---

## Web 界面 {#web-interface}

启动 Web 服务器，获得基于浏览器的工作流体验：

```bash
# Personal mode (localhost, no auth)
oxo-flow serve

# Team mode (multi-user, OAuth2)
oxo-flow serve --mode team

# HPC mode (cluster submit panel, scheduler auto-detected)
oxo-flow serve --mode hpc
```

打开 `http://localhost:8080` 访问 Web UI，功能包括：

- 带实时状态的 DAG 可视化
- 流水线验证与执行监控
- 从自然语言 AI 生成流水线
- 实时资源指标与诊断

详细配置见[部署模式](../how-to/deploy-modes.md)。

---

## 下一步 {#next-steps}

- **先做试点**：对于带样本维度的工作流，尝试 `oxo-flow run pipeline.oxoflow --samples first:2`，在扩展规模之前先在两个样本上运行完整流水线——参见[试点运行](../commands/run.md#pilot-runs-and-scale-up)。
- [你的第一个工作流](./first-workflow.md) —— 构建带环境的真实生物信息学流水线
- [变异检测流水线](./variant-calling.md) —— 完整的 NGS 分析教程
- [工作流示例库](../gallery/index.md) —— 17 个完整、经过验证的示例工作流
- [创建工作流](../how-to/create-workflow.md) —— `.oxoflow` 编写参考指南
- [命令参考](../commands/index.md) —— 所有 CLI 子命令和选项
