# 快速开始 {#quick-start}







!!! info "中文翻译说明"
    本页由 coding agent 直接依据英文原文逐页翻译；命令、代码、路径和诊断标识符保持不变。如语义存在疑问，请以英文原文为准；欢迎提交术语或译文修正。

    [阅读英文原文](https://traitome.github.io/oxo-flow/latest/tutorials/quickstart/)

从零开始，不到五分钟即可运行一条流水线。本教程假定你已[安装 oxo-flow](./installation.md)。

---

## 1. 初始化项目 {#1-initialize-a-project}

```bash
oxo-flow init my-pipeline
cd my-pipeline
```

这会创建：

```
my-pipeline/
├── my-pipeline.oxoflow    # Workflow definition
├── data/input.txt         # Starting input data
├── envs/                  # Environment specs
├── results/               # Output directory (created by init)
├── scripts/               # Helper scripts
└── .gitignore             # Bioinformatics-aware ignore file
```

---

## 2. 定义简单工作流 {#2-define-a-simple-workflow}

打开 `my-pipeline.oxoflow` 并替换内容：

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

!!! tip "输出目录自动创建"
    oxo-flow 会在运行规则前为每个声明的 `output` 创建父目录 —— shell 命令中无需 `mkdir -p`。上述 `data/` 和 `results/` 目录由引擎创建。

---

## 3. 验证 {#3-validate}

```bash
oxo-flow validate my-pipeline.oxoflow
```

```
✓ my-pipeline.oxoflow — 2 rules, 1 dependency
```

!!! warning "以警告为准，而不是退出码"

    即使存在警告，`validate` 也会退出 `0`。输入文件缺失、`sample_pattern` 未匹配任何文件，或 `{sample}` 通配符没有声明样本来源（没有 `sample_pattern`、`[[sample_groups]]` 或 `[[pairs]]`）—— 这些都是 `✓` 行下方的警告，而非错误：

    ```
    ✓ my-pipeline.oxoflow — 2 rules, 1 dependency

      ⚠ Warning: The following input files do not exist:
        - raw/sample1_R1.fastq.gz
    ```

    `✓ ... — N rules, M dependencies` 行只说明工作流*解析成功*。请认真阅读警告，并以 `run` 作为门禁：规则输入缺失或通配符无法绑定时，它会非零退出。

---

## 4. 试运行 {#4-dry-run}

预览执行计划而不运行任何内容：

```bash
oxo-flow dry-run my-pipeline.oxoflow
```

```
oxo-flow v0.37.0 — Rust-native bioinformatics pipeline engine
Plan: would run: 2 | skip: 0 | completed: 0 (DAG size: 2)
  1. create_data
     threads=2
     outputs: ["data/greeting.txt"]
     command: echo 'Hello from oxo-flow!' > data/greeting.txt
  2. transform
     threads=2
     outputs: ["results/uppercase.txt"]
     command: tr '[:lower:]' '[:upper:]' < data/greeting.txt > results/uppercase.txt
     input ✗: data/greeting.txt

Summary: 2 rules, total 4 threads declared, max 2 threads/rule

To execute:  oxo-flow run my-pipeline.oxoflow -j 1
```

!!! note "横幅仅在 TTY 显示"
    顶部的 `oxo-flow v0.37.0 — …` 行只在 stderr 为交互式终端时打印。在 nohup/CI/日志捕获运行中会被抑制（运行日志头和 `--version` 仍携带版本来源），因此从重定向输出复制的记录不会显示它。

---

## 5. 执行 {#5-execute}

```bash
oxo-flow run my-pipeline.oxoflow
```

```
oxo-flow v0.37.0 — Rust-native bioinformatics pipeline engine
DAG: 2 rules in dependency order
  1. create_data
  2. transform
  Running: create_data
  ✓ create_data (0.0s)
  Running: transform
  ✓ transform (0.0s)

Done: 2 succeeded, 0 skipped, 0 failed
✓ Report snapshot: …/.oxo-flow/reports/report-20261001-093232.json
✓ 2 output files verified (42B total)
```

!!! note "进度行取决于输出流"
    `Running:` / `✓` 进度行在 stderr **不是**交互式终端时打印（TTY 中以动画进度条替代）；`Done:` 后的 `✓ Report snapshot:` 行每次运行都打印，并指明写入 `.oxo-flow/reports/` 的 JSON 快照（参见[运行输出与日志](../commands/run.md#report-snapshots)）。为便于阅读，此处省略了 INFO 级跟踪行（工作流启动、JSON 事件）。

---

## 6. 检查结果 {#6-check-the-results}

你已经在 `my-pipeline/` 内（第 1 步已进入），可直接读取输出：

```bash
cat results/uppercase.txt
# HELLO FROM OXO-FLOW!
```

!!! success "需要验证什么"
    运行第一个工作流后，检查以下内容以确认成功：

    1. **输出文件存在**：`ls results/` 显示 `uppercase.txt`
    2. **内容正确**：文件包含预期的大写文本
    3. **没有错误文件**：检查 `.oxo-flow/` 是否有错误日志

    如果输出不符合预期，参见[故障排除指南](../how-to/troubleshooting.md)。

---

## 7. 可视化 DAG {#7-visualize-the-dag}

oxo-flow 提供多种方式可视化工作流结构。

### 终端视图（默认） {#terminal-view-default}

默认 `graph` 命令直接在终端打印风格化 ASCII 或树形表示：

```bash
oxo-flow graph my-pipeline.oxoflow
```

```text
oxo-flow v0.37.0 — Rust-native bioinformatics pipeline engine
┌──────────────────────────────────────────────┐
│  Workflow DAG: 2 rules, 1 dependencies       │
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

对于复杂流水线，可导出 Graphviz DOT 格式进行高分辨率渲染：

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

如果已安装 Graphviz，可渲染（macOS：`brew install graphviz`）：

```bash
oxo-flow graph my-pipeline.oxoflow -f dot -o dag.dot
dot -Tpng -o dag.png dag.dot
```

---

## 刚刚发生了什么？ {#what-just-happened}

1. oxo-flow 将 `.oxoflow` TOML 文件解析为 `WorkflowConfig`
2. DAG 引擎分析输入/输出依赖并构建有向无环图
3. 拓扑排序确定 `create_data` 必须先于 `transform` 运行
4. 本地执行器按顺序运行每条规则的 shell 命令
5. 每个步骤都报告成功或失败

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

- **先运行试验**：对于带样本维度的工作流，尝试 `oxo-flow run pipeline.oxoflow --samples first:2`，在两个样本上运行完整流水线后再扩展 —— 参见[试验运行](../commands/run.md#pilot-runs-and-scale-up)。
- [你的第一个工作流](./first-workflow.md) —— 构建带环境的真实生物信息学流水线
- [变异检测流水线](./variant-calling.md) —— 完整 NGS 分析教程
- [创建工作流](../how-to/create-workflow.md) —— `.oxoflow` 编写参考
- [命令参考](../commands/run.md) —— 探索所有 CLI 选项
