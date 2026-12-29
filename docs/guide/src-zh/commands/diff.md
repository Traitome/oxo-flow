# `oxo-flow diff` {#oxo-flow-diff}

!!! info "中文翻译说明"
    本页由 coding agent 直接依据英文原文逐页翻译；命令、代码、路径和诊断标识符保持不变。如语义存在疑问，请以英文原文为准；欢迎提交术语或译文修正。

    [阅读英文原文](https://oxo-flow-docs.invalid/latest/commands/diff/)

比较两个 `.oxoflow` 工作流文件并显示差异。

---

## 用法 {#usage}

```
oxo-flow diff <WORKFLOW_A> <WORKFLOW_B>
```

---

## 参数 {#arguments}

| 参数 | 描述 |
|---|---|
| `<WORKFLOW_A>` | 第一个工作流文件 |
| `<WORKFLOW_B>` | 第二个工作流文件 |

---

## 全局选项 {#global-options}

与所有 oxo-flow 命令一样，`diff` 接受全局标志 `--verbose` /
`-v`（调试级别日志）、`--quiet`（抑制信息性输出——省略版本横幅；`Diff:` 报告和退出码不受影响）、`--no-color`（禁用彩色输出，也遵循 `NO_COLOR` 环境变量），以及 `--json`（在 stdout 上输出一份机器可读的差异文档，并抑制人类可读/彩色报告——参见下方的 [JSON 输出](#json-output)）。

---

## 示例 {#examples}

### 比较两个工作流 {#compare-two-workflows}

```bash
oxo-flow diff v1.oxoflow v2.oxoflow
```

### 输出机器可读的差异 {#emit-a-machine-readable-diff}

```bash
oxo-flow diff --json v1.oxoflow v2.oxoflow
```

---

## 输出 {#output}

```
Diff: 2 difference(s) between v1.oxoflow and v2.oxoflow:
  • [rules] rule "bwa_align": shell command changed
  • [config] config variable changed: "threads"
```

---

## JSON 输出 {#json-output}

使用 `--json` 时，`diff` 会向 stdout 写入**一份** JSON 文档，并抑制人类可读报告，因此 CI 和工具可以直接消费该差异：

```json
{
  "difference_count": 2,
  "differences": {
    "config": [
      "config variable changed: \"threads\""
    ],
    "rules": [
      "rule \"bwa_align\": shell command changed"
    ]
  },
  "equal": false,
  "tool": "oxo-flow diff",
  "workflow_a": "v1.oxoflow",
  "workflow_b": "v2.oxoflow"
}
```

- 当工作流相同时，`equal` 为 `true`（此时 `differences` 为 `{}`，`difference_count` 为 `0`）。
- `differences` 是一个以差异类别为键的对象（`workflow`、`rules`、`config`、`defaults`、`pairs`、`sample_groups`）；键按排序顺序出现，每个类别内的描述也经过排序，因此对同一对工作流重复运行会输出字节完全一致的 JSON。
- 退出码保持不变：相同时为 `0`，发现差异时为 `1`。
- 使用 `--json` 时，如果任一工作流无法加载（文件缺失、TOML 或配置解析错误），`diff` 仍以 `1` 退出，但会在 stdout 输出共享的错误信封而不是留空——文件缺失时 `code` 为 `NOT_FOUND`，解析/配置错误时为 `PARSE`：

```json
{
  "command": "diff",
  "errors": [
    {
      "code": "NOT_FOUND",
      "message": "failed to parse nosuch.oxoflow: workflow file not found: nosuch.oxoflow"
    }
  ],
  "workflow_a": "nosuch.oxoflow",
  "workflow_b": "w1.oxoflow"
}
```

---

## 说明 {#notes}

- 对工作流结构进行语义比较，而不仅仅是逐行差异
- 检测工作流元数据（名称、版本、描述）、新增/删除的规则、每条规则的输入/输出/shell/线程/内存/环境、配置变量和默认值的变化
- 有助于在流水线开发过程中跟踪变更
- 输出到 **stdout**；与 `diff(1)` 一样，工作流相同时退出码为 `0` 并打印 `✓ Workflows are identical`，发现差异时为 `1`，因此脚本可以基于退出码进行分支
