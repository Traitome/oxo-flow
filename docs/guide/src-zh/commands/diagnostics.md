# oxo-flow 诊断 {#oxo-flow-diagnostics}







!!! info "中文翻译说明"
    本页由 coding agent 直接依据英文原文逐页翻译；命令、代码、路径和诊断标识符保持不变。如语义存在疑问，请以英文原文为准；欢迎提交术语或译文修正。

    [阅读英文原文](https://traitome.github.io/oxo-flow/latest/commands/diagnostics/)

从命令行枚举诊断目录——只读。

## 用法 {#usage}

```
oxo-flow diagnostics <ACTION> [WHAT] [--format <FORMAT>]
```

## 描述 {#description}

`oxo-flow diagnostics` 将引擎自身的诊断目录作为数据公开。
存在两个目录，二者均内置于二进制文件中：

- **runtime** — 运行时 [`DiagnosticsEngine`](../reference/diagnostics-engine.md) 用于匹配捕获的 stdout/stderr 的 31 个失败模式。每个条目报告其 id、错误类别、单行摘要、是否可自动修复、可修复它的配置路径（如有），以及它所涵盖的工具退出码。
- **scientific** — [Scientific Preflight Engine](../reference/diagnostics-engine.md#scientific-preflight-biological-contract-catalog) 在执行前检查 DAG 时发出的 55 条 `SCI-*` 科学预检规则。每个条目报告其稳定代码和单行摘要。

该命令读取引擎自身使用的表（`DiagnosticsEngine::catalog` 和 `sci_catalog`），因此绝不会枚举出引擎不知道的 id；并且有一项测试断言该命令的 id 与内部目录的 id 完全相等。向任一表添加模式或规则却未将其公开（或反之），都会导致该测试失败。

提供一个操作：

- `list [WHAT]` — 枚举目录。`WHAT` 为 `runtime`、`scientific` 或 `all`（默认值），用于选择列出哪些目录。

JSON 是默认输出（在 stdout 上机器可读，键顺序稳定——runtime 模式按 id 排序）；`--format text` 打印人类可读的摘要。

## 参数 {#arguments}

| 参数 | 描述 |
|----------|-------------|
| `[WHAT]` | 要列出的目录：`runtime`、`scientific` 或 `all`（默认值） |

## 选项 {#options}

| 选项 | 描述 |
|--------|-------------|
| `--format <FORMAT>` | `json`（默认值）或 `text` |
| `-v, --verbose` | 启用详细（调试级别）日志记录 |
| `--quiet` | 抑制非必要输出（版本横幅；运行时说明） |
| `--no-color` | 禁用彩色输出。同时遵循 `NO_COLOR` 环境变量 |
| `--json` | 将机器可读的 JSON 输出到 stdout（人类可读日志保留在 stderr） |

## 示例 {#examples}

```bash
# Both catalogs as JSON (default)
oxo-flow diagnostics list

# Only the runtime failure patterns
oxo-flow diagnostics list runtime --format text

# Only the SCI-* scientific preflight rules
oxo-flow diagnostics list scientific

# Machine-readable pipe
oxo-flow diagnostics list all --json | jq '.runtime.count, .scientific.count'
```

## 输出 {#output}

`diagnostics list all`（JSON）包含两个目录，每个目录都有一个 `count` 及其记录：

```json
{
  "action": "list",
  "command": "diagnostics",
  "runtime": {
    "count": 31,
    "patterns": [
      {
        "auto_fixable": true,
        "category": "data",
        "exit_codes": [1],
        "fix_config_path": null,
        "id": "bam_index_missing",
        "summary": "BAM index file (.bai) not found. Most tools (samtools, IGV) require a sorted and indexed BAM."
      }
    ]
  },
  "scientific": {
    "count": 55,
    "rules": [
      {
        "code": "SCI-AGG-RACE",
        "summary": "Fan-out dimensions not keyed by declared outputs cause concurrent races."
      }
    ]
  },
  "what": "all"
}
```

`--format text` 打印紧凑的人类可读列表：

```text
31 runtime diagnostic patterns:
- bam_index_missing (Data) [auto-fixable] — BAM index file (.bai) not found. ...

55 scientific preflight rules:
- SCI-AGG-RACE — Fan-out dimensions not keyed by declared outputs cause concurrent races.
...
```

## 说明 {#notes}

- 该命令为只读，绝不会访问网络或工作流文件：它枚举编译进二进制文件的目录。
- 上述示例中的计数是当前值；`diagnostics list` 报告你的构建版本中的值。
- `WHAT` 若不是 `runtime`、`scientific` 或 `all`（以及未知的 `--format`），会以非零状态退出，并给出指明有效选项的诊断信息。
- 这些目录与 Web 域重新导出的表相同（`crates/oxo-flow-web/src/domains/execution/diagnostics.rs`）；该命令是它们的 CLI 接口。
