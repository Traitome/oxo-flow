# `oxo-flow init` {#oxo-flow-init}

!!! info "中文翻译说明"
    本页由 coding agent 直接依据英文原文逐页翻译；命令、代码、路径和诊断标识符保持不变。如语义存在疑问，请以英文原文为准；欢迎提交术语或译文修正。

    [阅读英文原文](https://oxo-flow-docs.invalid/latest/commands/init/)

使用起始 `.oxoflow` 文件、目录结构和 `.gitignore` 初始化新的工作流项目。

---

## 用法 {#usage}

```
oxo-flow init [OPTIONS] <NAME>
```

---

## 参数 {#arguments}

| 参数 | 描述 |
|---|---|
| `<NAME>` | 项目名称（不得包含路径分隔符；同时用作默认目录名） |

---

## 选项 {#options}

| 选项 | 短选项 | 默认值 | 描述 |
|---|---|---|---|
| `--dir` | `-d` | `./<NAME>` | 输出目录（默认为项目名称） |
| `--force` | — | 关闭 | 覆盖现有工作流文件（其当前内容将丢失） |
| `--agent` | — | 关闭 | 同时生成智能体文档脚手架：`AGENTS.md`、`CLAUDE.md`，以及完整的 `SKILL.md` 手册（[agent-docs](./agent-docs.md)） |
| `--verbose` | `-v` | — | 启用详细（调试级别）日志记录 |
| `--quiet` | — | — | 抑制信息性输出（省略版本横幅和脚手架清单；错误和警告不受影响） |
| `--no-color` | — | — | 禁用彩色输出 |

> 此命令**不支持**全局 `--json` 标志——传入该标志会快速失败，而不是被静默忽略。此列表是**规范性的**（由 CLI 根据 `JSON_COMMAND_PATHS` 注册表生成，其他命令页面均指向此处）。机器可读输出可通过以下方式获得：`run`、`dry-run`、`validate`、`lint`、`test`、`status`、`wait`、`batch`、`resume`、`info`、`knowledge`（`search`/`get`/`list`/`stats`）、`diagnostics list`、`schema`、`license`、`ai`、`import`、`export-dsl`、`export-cwl`、`diff`、`provenance verify`/`diff`/`attest`/`attest-verify`/`export-crate`、`verify-data`、`audit verify`、`runs gc`、`graph`、`lock`、`env list`/`check`，以及 `cluster status`/`cancel`/`logs`。

---

## 示例 {#examples}

### 创建新项目 {#create-a-new-project}

```bash
oxo-flow init my-pipeline
```

### 在指定目录中创建 {#create-in-a-specific-directory}

```bash
oxo-flow init my-pipeline -d /projects/genomics/my-pipeline
```

### 使用智能体文档创建（AI 操作的项目） {#create-with-agent-docs-ai-operated-projects}

```bash
oxo-flow init my-pipeline --agent
# writes my-pipeline/AGENTS.md, CLAUDE.md, and SKILL.md alongside the workflow
```

`AGENTS.md` 是可编辑的入口文件（智能体安全摘要 + 项目说明），链接到完整的 `SKILL.md` 操作手册；`CLAUDE.md` 会为 Claude Code 导入它。有关在现有项目中刷新这些文件，请参阅 [`oxo-flow agent-docs`](./agent-docs.md)。

### 重新生成现有项目的脚手架 {#re-scaffold-an-existing-project}

```bash
# Refuses while my-pipeline.oxoflow exists — nothing is touched:
oxo-flow init my-pipeline
# error: workflow file 'my-pipeline/my-pipeline.oxoflow' already exists.
#        Re-run with --force to overwrite it ...

# Explicit overwrite (your edits to the generated files are lost):
oxo-flow init my-pipeline --force
```

---

## 输出 {#output}

```
oxo-flow v0.38.1 — Rust-native bioinformatics pipeline engine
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

所有输出（包括版本横幅）均写入 stderr；横幅仅在交互式终端中显示，并会被 `--quiet` 抑制。

### 生成的文件 {#generated-files}

**`<name>.oxoflow`** — 起始工作流文件：

```toml
[workflow]
name = "my-pipeline"
version = "0.1.0"
description = "A new oxo-flow pipeline"
author = ""

[config]
# Variables defined here are used in shell commands as {config.key}
sample_name = "example"
greeting = "Hello from oxo-flow!"

[defaults]
threads = 1
memory = "1G"

[[rules]]
name = "hello_world"
description = "A minimal rule that writes a greeting"
output = ["results/{config.sample_name}_output.txt"]
# The greeting is passed via the environment, not spliced into the shell —
# an apostrophe or quote in the config value cannot break the command
# (`--arg greeting=...` overrides the default).
envvars = { GREETING = "{config.greeting}" }
shell = "echo \"$GREETING\" > {output[0]}"
```

**`envs/example.yaml`** — 起始 Conda 环境规范。

**`scripts/example.sh`** — 起始辅助脚本。

**`data/`** — 预填充了一个 `input.txt` 示例，以便立即执行。

**`results/`** — 为工作流输出创建的空目录。

**`.gitignore`** — 预配置了生物信息学模式（BAM、VCF、索引文件、工作流输出）。

---

## 说明 {#notes}

- 如果输出目录不存在，则会创建它
- 如果工作流文件已存在，除非指定 `--force`，否则 oxo-flow 拒绝运行——重新初始化绝不会静默破坏手动编辑。使用 `--force`（或全新目录）时，会重新生成脚手架；其他所有起始文件（`envs/example.yaml`、`scripts/example.sh`、`data/input.txt`、`.gitignore`）仅在不存在时写入，因此现有文件始终会保留
- `--agent` 遵循相同规则：三个智能体文档仅在不存在时写入，因此重新初始化绝不会覆盖项目所有者的 `AGENTS.md` 编辑（可使用 `oxo-flow agent-docs --force` 显式刷新）
- 生成的 `.gitignore` 包含常见生物信息学文件类型和 oxo-flow 内部目录
- 脚手架是带注释的教学文件，有意不采用规范的 `format` 形式：`[workflow]` 在首位，注释说明模板变量和可选的第二条规则，因此 `oxo-flow format --check` 会按生成状态报告它需要格式化。就地格式化会丢弃这些注释并排序各节；当你把工作流作为自己的项目采纳时，先格式化一次，再强制 `--check`（见 [`format`](format.md#check-formatting-in-ci)）
