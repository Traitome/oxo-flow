# 运行谱系 {#run-lineage}

!!! info "中文翻译说明"
    本页由 coding agent 直接依据英文原文逐页翻译；命令、代码、路径和诊断标识符保持不变。如语义存在疑问，请以英文原文为准；欢迎提交术语或译文修正。

    [阅读英文原文](https://oxo-flow-docs.invalid/latest/reference/run-lineage/)

每次运行都有一个持久的 id，它的每次启动也有自己的 id。oxo-flow 把两者记录在检查点旁边，因此即使经过重试、移动或复制目录，仍能从结果追溯到产生它的运行。

- **运行（run）** 是一个检查点的结果谱系：检查点以及它所描述的输出。
- **尝试（attempt）** 是针对该运行的一次启动：`run`、`resume`、一次重试，或一个后台工作进程。

`oxo-flow status` 显示运行 id 及其各次尝试，`run --json` 和 `resume --json` 报告本次启动自己的 id。

---

## 新运行还是新尝试 {#new-run-or-new-attempt}

由检查点决定，而不是由命令名决定。

| 情况 | 记录内容 |
|---|---|
| 检查点存在 | 同一运行的一次新尝试 |
| 检查点不存在 | 一次新运行及其首次尝试 |
| 检查点不存在，且已记录的运行从未有过检查点 | 同一运行的一次新尝试 |
| 检查点存在，但没有谱系记录 | 一次带有 `predates_lineage: true` 的新运行及其首次尝试 |

- 在同一检查点上使用 `--resume-failed`、`--rerun`、`--from-rule`、`--verify-outputs` 或修改工作流，都是同一运行的尝试。每次尝试都会记录其工作流文件的摘要，因此可以看出修改。
- 若要在同一目录中开始新运行，请使用另一个 [`--checkpoint`](../commands/run.md#variant-checkpoints-checkpoint)。不同的变体检查点是各自独立的运行。
- 删除检查点后，下一次启动是新运行。旧运行的各行仍保留在文件中。
- 复制的目录保留其运行 id。此后两份副本各自记录自己的尝试，因此同一个运行 id 可能出现在两个位置。

**运行何时算作从未有过检查点。** 启动可能在首次保存检查点之前就失败，例如遇到语法错误。此时下一次启动会继续该运行，因此为计划中的运行指定的 id 不会因首次启动失败而丢失。为了与检查点被删除的情况区分，引擎会在首次保存检查点之后、任何规则启动之前写入事件 `checkpoint_written`，每次运行只写一次。在该事件之前被终止的进程没有运行过任何规则，其运行会继续；在该事件之后被终止的进程则可确定曾有过检查点。

以下规则决定哪些启动会被记录：

- 尝试在取得工作目录锁之后、解析工作流之前记录。此后失败的启动也是一次尝试。更早被拒绝的启动（目录正在使用，或指定的 id 被拒绝）则不是。
- 使用 `--background` 时，后台工作进程才是尝试，启动它的前台进程不做任何记录。
- `dry-run` 不做任何记录。报告 `nothing_to_resume` 的 `resume` 也不做任何记录。
- 应用修复后的验证重跑属于启动它的那次尝试。

---

## 指定自己的 id {#giving-your-own-ids}

```bash
oxo-flow run pipeline.oxoflow --run-id cohort-7 --attempt-id cohort-7.1
oxo-flow resume .oxo-flow/checkpoint.json --run-id cohort-7 --attempt-id cohort-7.2
```

不使用这些选项时，oxo-flow 会生成随机 UUID（版本 4）。id 是不透明的文本：不能为空，最多 128 字节，且不含控制字符。

在以下情况下，启动会在任何规则运行之前被拒绝（退出码 1）：

- `--run-id` 与本次启动将要继续的已记录运行不同，或者指向一个检查点已不存在的早先运行。
- `--attempt-id` 已在该运行中使用过。
- 指定了 id 但无法写入记录。

未指定 id 时，无法写入记录只会产生警告，运行继续进行。

---

## 文件 {#the-file}

记录文件是 `<checkpoint>.lineage.jsonl`，默认为 `.oxo-flow/checkpoint.json.lineage.jsonl`。每行是一个 JSON 对象：

```json
{"schema_version":1,"event":"run","run_id":"cohort-7","at":"2027-01-02T09:00:00Z","predates_lineage":false}
{"schema_version":1,"event":"attempt_started","run_id":"cohort-7","attempt_id":"cohort-7.1","at":"2027-01-02T09:00:00Z","command":"run","oxo_flow_version":"0.39.0","workflow_sha256":"sha256:9f86d081…"}
{"schema_version":1,"event":"checkpoint_written","run_id":"cohort-7","attempt_id":"cohort-7.1","at":"2027-01-02T09:00:01Z"}
{"schema_version":1,"event":"attempt_ended","run_id":"cohort-7","attempt_id":"cohort-7.1","at":"2027-01-02T09:12:40Z","outcome":"succeeded"}
```

| 事件 | 除 `schema_version`、`event`、`run_id`、`at` 之外的字段 |
|---|---|
| `run` | `predates_lineage`：检查点早于本记录，更早的尝试未知 |
| `attempt_started` | `attempt_id`；`command`（`run`、`resume` 或 `test`）；`oxo_flow_version`；`workflow_sha256`，与检查点中的 `workflow_content_hash` 值相同，文件无法读取时不存在 |
| `checkpoint_written` | `attempt_id`；每次运行最多一次 |
| `attempt_ended` | `attempt_id`；`outcome`（`succeeded` 或 `failed`） |

读取该文件的程序应遵守以下规则：

- 只会追加行。文件从不重写，因此旧版 oxo-flow 不会丢弃新版写入的内容。
- 忽略未知字段和未知事件。它们不会改变 `schema_version`。
- 崩溃可能截断最后一行。下一个写入者会先结束该行，再追加自己的行。遇到无法读取的行请跳过并继续；oxo-flow 也是如此处理，并以文件名和行号指出该行。
- 文件中的最后一个运行是当前运行。
- 没有 `attempt_ended` 的尝试要么仍在运行，要么其进程已被强制终止或被信号停止。没有存活进程持有工作目录锁时，`status` 将其显示为 `interrupted`，否则显示为 `running`。锁属于目录：当同一目录中的另一个检查点正在运行时，已被终止的尝试也会显示为 `running`。
- 如果该文件的位置是符号链接，oxo-flow 不会跟随；文件大于 64 MiB 时也不会读取。

---

## 其他工具可以依赖什么 {#what-other-tools-can-rely-on}

谱系文件标识运行和尝试。运行产生了什么记录在检查点中。以下是它的保证和限制。

| 检查点字段 | 记录了什么 | 没有记录什么 |
|---|---|---|
| `output_manifests` | 每个声明了输出且成功的规则，无论是否使用 `--provenance`：每个输出的路径、大小和 `sha256` | 超过 64 MiB（`OXO_FLOW_MANIFEST_HASH_MAX_BYTES`）的文件以及任何非普通文件没有 `sha256`。不存在即表示未验证。没有修改时间。由 oxo-flow 自己删除的输出（例如临时文件）没有条目 |
| `input_manifests` | 每个输入的路径、大小、修改时间和 `hash` | 超过 64 MiB 的文件没有 `hash` |
| `checksums` | 输出的校验和 | 仅在使用 `--provenance` 时，或规则自身设置了 `checksum` 时才写入。规则再次运行而两者皆无时，旧条目仍然保留，因此可能描述的是更早的输出。请与 `output_manifests` 对照 |
| `when_verdicts` | 每个规则一个真或假 | 得出该结果的值 |
| `rule_runs` | 每个规则的最新记录 | 更早的尝试。规则再次运行时会覆盖其记录和输出清单 |

- **没有输出历史。** 谱系文件不复制清单。若要保留某次尝试的值，请在该尝试结束时复制检查点。
- **路径不可移植。** 检查点记录工作流和工作目录的绝对路径，`resume` 要求工作流仍在所记录的路径上。在移动或复制后的目录中，请对新位置的工作流使用 `run`。运行 id 不依赖任何路径。
- **自我声明，未经认证。** `.oxo-flow/` 位于规则运行的目录之内，任何规则都可以写入。这些 id 和记录是协作进程提供的证据，不能用来防范恶意进程。
- **旧检查点。** 早于此功能的检查点没有运行 id，`status` 会说明这一点。oxo-flow 不会为其虚构过去。下一次尝试会开始记录。
- **清理。** [`clean`](../commands/clean.md) 和 [`runs gc`](../commands/runs.md) 不读取谱系文件。
