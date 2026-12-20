# `oxo-flow clean` {#oxo-flow-clean}







!!! info "中文翻译说明"
    本页由 coding agent 直接依据英文原文逐页翻译；命令、代码、路径和诊断标识符保持不变。如语义存在疑问，请以英文原文为准；欢迎提交术语或译文修正。

    [阅读英文原文](https://traitome.github.io/oxo-flow/latest/commands/clean/)

清理工作流输出和临时文件；删除的文件是工作流规则中声明为 `output` 的文件。

---

## 用法 {#usage}

```
oxo-flow clean [OPTIONS] <WORKFLOW>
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
| `--dry-run` | `-n` | — | 显示将要清理的内容，但不执行删除 |
| `--force` | — | — | 实际删除文件（不指定时，clean 默认为试运行） |
| `--orphans` | — | — | 清理孤立的临时文件（中断的转换操作产生的分块） |
| `--workdir` | `-d` | — | `.oxo-flow` 产物的工作目录（默认：工作流文件所在目录） |
| `--verbose` | `-v` | — | 启用调试级别日志记录 |

---

## 示例 {#examples}

### 预览将要清理的内容 {#preview-what-would-be-cleaned}

```bash
oxo-flow clean pipeline.oxoflow -n
```

### 清理（默认为试运行） {#clean-defaults-to-dry-run}

```bash
# Without --force, clean only previews what would be deleted
oxo-flow clean pipeline.oxoflow
```

### 确认后清理 {#clean-with-confirmation}

```bash
# With --force, files are deleted (an interactive confirmation
# prompt is shown when run in a terminal)
oxo-flow clean pipeline.oxoflow --force
```

### 清理中断的转换操作产生的孤立分块 {#clean-orphaned-chunks-from-interrupted-transforms}

```bash
# When a transform operation is interrupted (Ctrl+C), chunk files
# may remain in .oxo-flow/chunks/. Use --orphans to clean them.
oxo-flow clean pipeline.oxoflow --orphans
```

---

## 输出 {#output}

### 试运行输出 {#dry-run-output}

```
oxo-flow v0.37.0 — Rust-native bioinformatics pipeline engine
Would clean (dry-run):
  results/trimmed/sample1_R1.fastq.gz (exists)
  results/trimmed/sample1_R2.fastq.gz (exists)
  results/aligned/{sample}.bam (no files matched)
  results/report.html (not found)

Total: 4 patterns → 2 files (+ 1 unresolved wildcards)

Run with --force to actually delete these files.
```

### 清理输出 {#clean-output}

```
oxo-flow v0.37.0 — Rust-native bioinformatics pipeline engine
⚠ 2 files will be deleted. Continue? [y/N]
y
  ✓ results/trimmed/sample1_R1.fastq.gz
  ✓ results/trimmed/sample1_R2.fastq.gz

Done: 2 deleted, 0 failed, 1 not found, 1 wildcard skipped, 0 rejected, 0 protected
```

---

## 注意事项 {#notes}

- **通配符模式**（包含 `{` 和 `}`）会作为 glob 模式在文件系统上解析；未匹配任何文件的模式会报告为 `(no files matched)`，删除时跳过
- **路径遍历防护** — 删除时，以 `/`、`~` 开头或包含 `..` 的路径会被严格拒绝，标记为 `rejected`，且绝不会被删除
- **不存在的文件**会被静默跳过（不计为错误）
- 当工作目录中有运行处于活动状态时，clean 会拒绝删除（该运行的
  检查点和输出不能在运行途中消失）；`--force` 会覆盖此限制
  并发出警告
- 未指定 `--force` 时，不会删除任何文件 — clean 默认为试运行
- 指定 `--force` 时，会在交互式确认提示后删除文件（当 stdin 不是终端时会跳过该提示）
- 在确认执行清理前，可使用 `--dry-run` 预览会受影响的文件列表
- 仅以规则 `output` 中声明的文件为目标 — 输入文件、脚本和环境规范永远不会被删除
- `clean` 也是
  [`[engine]` 磁盘压力防护](./run.md#disk-pressure-monitoring-engine) 的手动应急出口：
  当运行因可用空间持续低于 `min_free_disk` 而中止时，清理
  中间产物（或手动删除它们），然后从检查点执行 `oxo-flow resume`
