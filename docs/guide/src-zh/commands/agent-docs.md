# `oxo-flow agent-docs` {#oxo-flow-agent-docs}







!!! info "中文翻译说明"
    本页由 coding agent 直接依据英文原文逐页翻译；命令、代码、路径和诊断标识符保持不变。如语义存在疑问，请以英文原文为准；欢迎提交术语或译文修正。

    [阅读英文原文](https://traitome.github.io/oxo-flow/latest/commands/agent-docs/)

将面向智能体的文档脚手架生成到项目中，让 AI 智能体能够安全地操作项目：一个可编辑的 `AGENTS.md` 入口文件、一行 `CLAUDE.md` 导入，以及完整的规范 `SKILL.md` 操作手册。

---

## 用法 {#usage}

```
oxo-flow agent-docs [OPTIONS]
```

适用于任何项目目录——无论项目是新建还是已有。`oxo-flow init --agent`
在创建项目时会运行相同的脚手架。

---

## 选项 {#options}

| 选项 | 短选项 | 默认值 | 描述 |
|---|---|---|---|
| `--dir` | `-d` | `.` | 目标目录 |
| `--force` | — | 关闭 | 覆盖现有智能体文档（用户编辑将丢失） |
| `--verbose` | `-v` | — | 启用详细（调试级别）日志记录 |
| `--quiet` | — | — | 抑制信息性输出（省略逐文件脚手架行；错误和警告不受影响） |

---

## 生成的文件 {#generated-files}

| 文件 | 用途 |
|---|---|
| `AGENTS.md` | **智能体首先读取的入口点。** 包含不可协商的数据安全摘要、指向 `SKILL.md` 的相对链接，以及可编辑的“项目备注”部分。此文件属于项目所有者——未经 `--force` 绝不会被覆盖。 |
| `CLAUDE.md` | 一行：`@AGENTS.md`。Claude Code 会导入入口文件，因此对 `AGENTS.md` 的用户编辑会自动传递。 |
| `SKILL.md` | 完整的 [AI 智能体技能](../SKILL.md) 操作手册，嵌入在 CLI 二进制文件中并原样写入——七阶段分析循环、静态门禁、执行、监控、QC、交付，以及具有约束力的数据安全契约。 |

`AGENTS.md` 是大多数智能体工具（Codex、Cursor、Jules、Claude Code）读取的开放约定；其他工具可以指向它，或直接指向 `SKILL.md`。

---

## 示例 {#examples}

### 向现有项目添加智能体文档 {#add-agent-docs-to-an-existing-project}

```bash
cd my-pipeline
oxo-flow agent-docs
```

### 在 oxo-flow 升级后刷新 {#refresh-after-an-oxo-flow-upgrade}

生成的文件会带有写入时的版本。升级 oxo-flow 后，刷新骨架（这会**覆盖**你对 `AGENTS.md` 的编辑——请先复制出原有内容，或将项目特定内容保留在“项目备注”部分，刷新后再合并回去）：

```bash
oxo-flow agent-docs --force
```

### 创建带有智能体文档的新项目 {#create-a-new-project-with-agent-docs}

```bash
oxo-flow init my-pipeline --agent
```

---

## 智能体如何使用这些文件 {#how-agents-use-the-files}

1. `AGENTS.md` 提供入口上下文：内联的安全规则、项目备注，以及指向 `SKILL.md` 的指针。
2. `SKILL.md` 是规范手册：每个任务完整阅读一次，并按需遵循其中的链接。
3. 数据安全契约（输入只读、变更前快照、临时工作区仅限于 `.oxo-flow/agent/`、操作日志）约束智能体运行的每一条命令——参见 [智能体安全与工作区纪律](../how-to/agent-safety.md)。

---

## 备注 {#notes}

- `SKILL.md` 在构建时从文档规范（`docs/guide/src/SKILL.md`）嵌入；当两者出现分歧时，`make skill-drift`（一个 `make ci` 门禁）会失败。`make sync-skill` 刷新嵌入副本。
- 除非传入 `--force`，否则保留现有文件；即使使用 `--force`，`oxo-flow init --agent` 也绝不会覆盖智能体文档。
