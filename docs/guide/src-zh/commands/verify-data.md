# verify-data {#verify-data}








!!! info "中文翻译说明"
    本页由 coding agent 直接依据英文原文逐页翻译；命令、代码、路径和诊断标识符保持不变。如语义存在疑问，请以英文原文为准；欢迎提交术语或译文修正。

    [阅读英文原文](https://traitome.github.io/oxo-flow/latest/commands/verify-data/)

根据供应商 md5 伴随文件（`md5sum` 文本格式）验证数据树，一次报告不匹配、缺失和多余文件。将事件后审计和恢复后验证合并为单一命令。

## 用法 {#usage}

```bash
oxo-flow verify-data <TREE> --from <MD5_FILE> [OPTIONS]
```

## 说明 {#description}

交付物通常附带 `md5.txt` 伴随文件——事发后的目录树若附带它，即使其他信息都不可用，也能保留损坏文件的原始哈希。`verify-data` 遍历 `<TREE>`，将伴随文件列出的每个文件与记录的 md5 比较，然后扫描树中伴随文件未列出的文件（多余项）。

- 伴随文件路径相对于 `<TREE>` 解析。接受两种标准 `md5sum` 文本形式：`d41d8cd9…42  path`（两空格）和 `d41d8cd9…42 *path`（空格 + 星号，二进制模式）。伴随文件路径的前导 `./` 会被去除，使从树内写入的伴随文件与带尾随斜杠传入的树一致。
- 伴随文件中的空行和 `#` 注释会被跳过。
- 格式错误的伴随文件行（摘要不是 32 个十六进制字符、路径为空、路径重复，或路径通过 `..` 或绝对路径逃逸树）是硬错误，并指出行号。静默跳过该行会把损坏交付物报告为干净——这正是此命令要捕获的失败。
- 树内引擎自身的 `.oxo-flow/` 产物目录在多余项遍历时跳过；它是记账数据，绝不是交付内容。如果伴随文件本身位于树内，会将其排除在多余项扫描之外（将它与自身哈希总会不匹配）。
- FIFO 和其他非普通文件绝不会打开进行校验和计算（与运行时校验和辅助函数相同的 stat-first 门禁——对无写入者的 FIFO 调用 `File::open` 会永久阻塞）。
- 绝不跟随符号链接。伴随文件未列出的符号链接不会报告为多余项（遍历既不跟随也不哈希）；伴随文件列出的符号链接会通过其目标解析——哈希的是目标内容，因此重定向或损坏的目标仍会不匹配并使审计失败。必须包含链接的交付物应单独审计；`verify-data` 的判定仅覆盖普通文件。
- 无法读取的子目录（例如丢失执行权限）不会静默缩小审计范围：遍历会将遍历失败报告为带 `tree walk failed` 注释的多余条目，摘要的 `extra` 计数包含它，因此审计退出 `1`，而不是通过一个无法完整检查的树。即使对于引擎内部（`.oxo-flow/`）或忽略路径，这也刻意失败关闭——无法读取目录意味着部分树从未被看到，从而使干净判定失效。

## 选项 {#options}

| 选项 | 说明 |
|--------|-------------|
| `<TREE>` | 要验证的目录（位置参数） |
| `--from <MD5_FILE>` | 验证所依据的 md5 伴随文件，采用 `md5sum` 文本格式 |
| `--json` | 在 stdout 输出机器可读 JSON 文档；供人阅读的报告仍在 stderr |
| `-v, --verbose` | 启用详细（debug 级）日志 |
| `--quiet` | 抑制信息性输出——省略版本横幅；验证报告、错误和警告不受影响（已验证：使用 `--quiet` 时输出逐字节一致） |
| `--no-color` | 禁用彩色输出（也尊重 `NO_COLOR`） |

## 退出码 {#exit-code}

每个列出文件均匹配且没有缺失或多余项时为 `0`；任何列出文件不匹配、缺失或未列出时为 `1`——因此该命令可直接用于脚本和恢复后门禁。（空伴随文件——零个列出文件——会报告提示，并在不扫描多余项的情况下退出 `0`。）共享 CLI 退出码契约（各命令中 `0`/`1`/`2` 的含义）见 [`run`](run.md#exit-codes)。

## 示例 {#examples}

```bash
# Audit a delivery against its sidecar
oxo-flow verify-data raw/ --from raw/md5.txt

# Machine-readable result for scripts
oxo-flow --json verify-data raw/ --from raw/md5.txt

# Gate a recovery: only proceed when the restored tree is byte-clean
oxo-flow verify-data raw/ --from raw/md5.txt && oxo-flow run pipeline.oxoflow
```

## 输出 {#output}

供人阅读的报告在 stderr；退出码承载判定：

```text
Verify Data /data/raw against /data/raw/md5.txt

  ✓ raw/S1.fastq 020a9b001f7b28cef19de98df57a904d
  ✓ raw/S2.fastq 8d395b7db458642f77197096769d0ce9
  ✗ raw/S3.fastq (expected: 513464b728fd8dec2039cff5710be0ca, actual: ec8f8521de9a1c8b70d2138a65ee6c50)
  ! raw/notes.txt (not listed in sidecar, md5 7b48666b13c02ffd7122df4275adc002)

Summary: 2 matched, 1 mismatched, 0 missing, 1 extra (not listed)
```

## JSON 输出 {#json-output}

使用 `--json` 时，stdout 仅包含文档（`entries` 字节稳定：先按路径排序的伴随文件条目，再按路径排序的多余条目）：

```json
{
  "command": "verify-data",
  "tree": "/data/raw",
  "from": "/data/raw/md5.txt",
  "matched": 2,
  "mismatched": 1,
  "missing": 0,
  "extra": 1,
  "entries": [
    {
      "file": "raw/S1.fastq",
      "status": "matched",
      "expected": "020a9b001f7b28cef19de98df57a904d",
      "actual": "020a9b001f7b28cef19de98df57a904d"
    },
    {
      "file": "raw/S3.fastq",
      "status": "mismatched",
      "expected": "513464b728fd8dec2039cff5710be0ca",
      "actual": "ec8f8521de9a1c8b70d2138a65ee6c50"
    },
    {
      "file": "raw/notes.txt",
      "status": "extra",
      "actual": "7b48666b13c02ffd7122df4275adc002"
    }
  ]
}
```

条目状态：`matched`、`mismatched`（包括校验和读取失败，携带 `note`）、`missing`（伴随文件列出但磁盘不存在）和 `extra`（磁盘存在但未列出——按定义没有 `expected`；也包括无法读取子目录的遍历失败，携带 `tree walk failed` 注释而非校验和）。

## 注意 {#notes}

- 该命令是纯审计：绝不修改树、伴随文件或任何检查点状态。
- 使用 md5 是因为供应商伴随文件提供该格式；它是检测面，不是安全边界。若要防篡改证据，引擎自身的来源证明校验和（sha256）仍是权威来源——见[provenance](provenance.md)。
- 要在运行期间持续检测漂移（而非一次性审计），请在 `[engine] protected_data_trees` 下声明该树——见[run](run.md#protected-data-trees-protected_data_trees)。

## 另请参阅 {#see-also}

- [provenance](provenance.md)——对照检查点存储的校验和验证运行输出
- [run](run.md#protected-data-trees-protected_data_trees)——运行期间整树漂移检测
- [工作流格式参考](../reference/workflow-format.md)——`[engine]` 部分
- [Web API 参考](../reference/web-api.md)——`POST /api/data/verify` 通过 HTTP 对用户工作区树执行此审计
