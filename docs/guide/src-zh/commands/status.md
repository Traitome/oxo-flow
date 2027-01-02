# `oxo-flow status` {#oxo-flow-status}

!!! info "中文翻译说明"
    本页由 coding agent 直接依据英文原文逐页翻译；命令、代码、路径和诊断标识符保持不变。如语义存在疑问，请以英文原文为准；欢迎提交术语或译文修正。

    [阅读英文原文](https://oxo-flow-docs.invalid/latest/commands/status/)

显示检查点文件中的执行状态。展示哪些规则成功完成、哪些失败、哪些仍在运行或被中断；使用 `--timing` 时还显示每规则实际耗时和总运行时间。

对于必须*阻塞*直到运行结束的脚本监督，请改用 [`oxo-flow wait`](wait.md)：它轮询同一检查点以及工作目录锁/后台 PID，并返回结构化退出状态。

---

## 用法 {#usage}

```
oxo-flow status [OPTIONS] [CHECKPOINT]
```

---

## 参数 {#arguments}

| 参数 | 说明 |
|---|---|
| `[CHECKPOINT]` | 检查点 JSON 文件路径。默认为当前目录下 `.oxo-flow/checkpoint.json`。也接受工作流（`.oxoflow`）文件：当 `<workflow-dir>/.oxo-flow/checkpoint.json` 存在时自动解析 |

---

## 选项 {#options}

| 选项 | 短参数 | 说明 |
|---|---|---|
| `--workdir <DIR>` | | 在此运行目录下解析默认检查点（`<DIR>/.oxo-flow/checkpoint.json`）——与 `run --workdir` 语义相同；给出显式 CHECKPOINT 路径时忽略 |
| `--timing` | | 显示每规则实际耗时、采样峰值 RSS 和总运行时间，最慢优先 |
| `--limit <LIMIT>` | `-n` | `--timing` 视图中的最大规则数（默认 10；需要 `--timing`） |
| `--json` | | 向 stdout 输出机器可读 JSON |
| `--verbose` | `-v` | 启用 debug 级日志（全局） |
| `--quiet` | — | 抑制信息性输出——省略版本横幅和 tracing 日志行；检查点列表、警告和 `--json` 输出不受影响（全局） |
| `--no-color` | — | 禁用彩色输出，也尊重 `NO_COLOR` 环境变量（全局） |

---

## 示例 {#examples}

```bash
# Status from the default checkpoint in the current directory
oxo-flow status

# Status from an explicit checkpoint
oxo-flow status .oxo-flow/checkpoint.json

# Same thing via the workflow file — resolves .oxo-flow/checkpoint.json
# next to it when that exists (handy while a run is live)
oxo-flow status pipeline.oxoflow

# Status for a run that executed with --workdir somewhere else
oxo-flow status --workdir runs/cohort-2026-09

# Per-rule timings, slowest 5 rules
oxo-flow status --timing -n 5

# Machine-readable output including timings
oxo-flow status --timing --json
```

---

## 工作流文件参数 {#workflow-file-arguments}

将工作流（`.oxoflow`）文件而非检查点传给 `status` 是常见错误——尤其是在运行中，很自然会想指向流水线定义。`status` 会妥善处理而不是拒绝：

- 如果 `<workflow-dir>/.oxo-flow/checkpoint.json` 存在，直接使用并打印解析结果：

  ```
  Note: 'pipeline.oxoflow' is a workflow file — using its sibling checkpoint './.oxo-flow/checkpoint.json'.
  ```

- 如果同级检查点不存在，错误会指出检查的确切路径以及创建方法：

  ```
  Warning: 'pipeline.oxoflow' appears to be a workflow file, not a checkpoint.
    No checkpoint found at './.oxo-flow/checkpoint.json' — 'status' expects a checkpoint file (JSON).
    Run 'oxo-flow run pipeline.oxoflow' first to create one.
  ```

显式提供的非工作流 CHECKPOINT 路径绝不会被质疑。

---

## 输出 {#output}

```
oxo-flow v0.39.0 — Rust-native bioinformatics pipeline engine
Status: .oxo-flow/checkpoint.json
  State as of 118s ago (checkpoint written 14:32:07 local)
  Completed: 3
  Failed:    1
  Skipped (when-gated off): 2

Completed rules:
  ✓ align
  ✓ sort_bam
  ✓ trim_reads

Failed rules:
  ✗ mark_duplicates

Skipped (when condition false):
  ⊘ filter_cohort_S2
  ⊘ filter_cohort_S1
```

### 运行中与中断规则 {#running-and-interrupted-rules}

`status` 呈现检查点中未结算的执行状态，而不是隐藏它。被终止的运行可能留下标记为 `running` 的规则（SIGKILL，未优雅刷新），或在后续调用对账检查点后进入引擎持久化中断标记集合；集群运行也可能记录非终止的 `running`/`pending` 执行记录。三者一起列在 `Running` 下：

```
  Running:   1

Running rules:
  recorded as running or interrupted — live, or stale from a run that died; resolved on the next run
  ▶ align
```

`--json` 文档在增量 `running` 键下携带相同已排序名称（仅在列表非空时出现，因此未变化检查点保持原有字节）：

```json
"running": ["align"]
```

下次 `run` 或 `resume` 时，仍在展开工作流中的规则会重新执行——其部分输出绝不会通过新鲜度门禁——其已完成下游也会随之失效。**从工作流移除的**规则和**被 `when` 门禁跳过的**规则（包括来源感知计划实际剪枝的下游规则；硬输入文件已存在的下游规则不会被剪枝，并保持为中断种子）则会清除临时运行/中断标记，避免显示为幽灵运行；不可信输出否决转移到持久化 `rerun_required` 集合，它**不**显示在 `Running` 下，但会使后续符合条件的运行（门禁重新启用、规则重新加入）失效并重新执行规则，而不是信任部分输出。终止执行和显式失效会清除否决；对于永久从工作流移除的规则，其否决会无限期保留，因此重新加入它仍会重新执行部分输出（`resume` 会持续提示，直到它被重新执行、失效或检查点被清理）。每种终止判定——成功、失败、取消或任何跳过（when-false、可选输入缺失、无 shell/脚本）——都会清除临时标记；当跳过/剪枝规则有非终止 `rule_runs` 记录时，该记录会重写为终止 `skipped` 并注明原因，同时保留命令/时间戳/尾部。在 `--samples` 试点/子集运行期间，移除规则剪枝会**完全**跳过（包括真正从工作流移除的规则），因此没有配置实例会在试点中途丢失中断标记；下次未过滤运行会剪枝真正移除的规则，并重新执行未选中的实例。检查点无法判断存活进程是否拥有 `running` 条目；活跃运行会保留标记直到规则结算。最近一次尝试被中断的已完成规则也会出现在[陈旧原因](#staleness-reasons)下，原因为 `interrupted`。

!!! note "Web 运行监控界面"
    CLI `status` 视图直接读取检查点（包括持久化 `interrupted_rules` 标记）。Web 运行监控器的节点投影（`/api/runs/{id}/status`）从运行行和检查点 `running` 集合/执行日志派生实时节点，目前不消费 CLI 专有的 `interrupted_rules`/`rerun_required` 标记——如果对账已清除 `running` 但下次运行尚未执行时在那里检查检查点，这会是一个残余问题。

### 快照新鲜度 {#snapshot-freshness}

`status` 读取运行已刷新的快照，而非实时状态——引擎定期写检查点，因此繁忙运行中文件可能落后真实执行一分钟以上。横幅下一行报告快照年龄：

```
  State as of 118s ago (checkpoint written 14:32:07 local)
```

年龄超过 5 分钟时，该行切换为警告——健康运行中这是刷新滞后，不一定是进度停滞：

```
  Warning: Snapshot is 412s old (checkpoint written 14:32:07 local) — flush lag, not necessarily stalled progress
```

年龄根据检查点文件修改时间计算，因此也反映带外写入（例如监控包装器复制文件）。无法获得 mtime 时完全省略该行。

### 被 when 门禁关闭的规则 {#when-gated-off-rules}

`when` 条件评估为 false 的规则是**跳过**，不是失败。执行器绝不会将此类规则写入 `failed_rules`（判定会剪除任何陈旧条目），显示层也会对账旧检查点：`failed_rules` 中 `when_verdicts` 记录判定为 `false` 的条目会报告为门禁关闭，而不是失败——文本视图位于 `Skipped (when condition false)`，JSON 中位于 `skipped_by_when` 键而不是 `failed`。相同对账适用于恢复横幅：记录判定为 `false` 的规则在那里计为跳过，且恢复时会重新判定门禁（见[检查点与恢复](run.md#checkpointing-and-resuming)）。

```
  Completed: 2
  Failed:    0
  Skipped (when-gated off): 1

Completed rules:
  ✓ trim
  ✓ align

Skipped (when condition false):
  ⊘ qc_report — condition evaluated to false
```

```json
"failed": [],
"skipped_by_when": ["qc_report"]
```

### 陈旧原因 {#staleness-reasons}

当检查点的工作流文件仍存在且可解析时，`status` 按 `run` 会采用的方式对每条已完成规则分类，并解释**每条规则现在为何会重新运行**——输出被删除、输入清单不匹配、配置变化或上游规则级联。该部分（以及 `staleness` JSON 键）仅在**至少一条已完成规则会重新运行**时出现——全部最新的检查点只显示普通完成/失败列表：

```
Staleness reasons (as of now):
  why each completed rule would re-run under the current workflow+config
  ✓ align — input changed (recorded input manifest (paths/size/mtime) no longer matches disk)
  ✓ trim_reads — up to date
```

显示为最新的规则在下次 `run` 时保留检查点信用。同一映射在 `--json` 输出中可用：

```json
"staleness": {
  "align": {
    "status": "input changed",
    "detail": "recorded input manifest (paths/size/mtime) no longer matches disk"
  }
}
```

分类为只读：绝不写检查点或在磁盘记录基线。陈旧性对照**检查点记录的运行工作目录**判定——即原始 `run` 执行的目录——因此工作流文件位于别处的 `run -d <scratch>` 与 `dry-run --workdir <scratch>` 分类方式完全相同（未记录工作目录的旧检查点回退到工作流文件目录）。工作流文件缺失或无法解析时，该部分退化为普通完成/失败列表。

### 孤立完成记录 {#orphaned-completions}

每次规划都会从磁盘重新推导 [`sample_pattern`](../reference/workflow-format.md) 发现域。检查点持久化完成记录构建时的域（`sample_pattern_domains`，按声明模式取并集），因此 `status` 能发现样本文件消失的情况：实例从当前计划退出，但检查点仍声称它已完成，记录输出仍在磁盘。除了列在 `Completed rules` 下（记录仍存在），`status` 还会在 stderr 报告（`--json` 模式也如此，以保持 stdout 为单个文档），并放入增量 `orphaned_completions` JSON 键：

```
Warning: 1 instance completed with sample_pattern 'data/{sample}.txt' whose sample file is no longer discovered — the checkpoint still claims it as complete, but it is not in the current plan; recorded outputs are left on disk (never deleted automatically):
  ⚠ count_auto-discovered_b — sample 'b' is gone from the discovery domain (recorded output: res/b.count)
  hint: restore the sample file to re-admit it (a changed input re-executes the rule); if the sample is retired, remove the stale output and completion record
```

```json
"orphaned_completions": [
  {
    "rule": "count_auto-discovered_b",
    "sample": "b",
    "pattern": "data/{sample}.txt",
    "outputs": ["res/b.count"]
  }
]
```

该键仅在至少一个完成记录孤立时出现——域未变化时不写任何内容。`outputs` 列出规则记录的声明输出，检查点没有输出清单时保持空数组（未知绝不编造）。绝不删除任何内容：恢复样本文件会清除报告，内容变化时现有输入清单失效会重新执行规则（见[输入变化与清单失效](run.md#input-changes-and-manifest-invalidation)）。由于持久化域是并集，报告会跨后续运行保留，直到完成声明被解决。该字段出现前写入的检查点加载时没有记录域，因此直到下次 `run` 记录后才报告。对于打包运行（工作流提取到系统临时目录，数据位于记录的 `--workdir`），`status` 应用与 `run` 相同的发现回退，因此真实样本绝不会被误认为消失。当所有样本文件消失时，工作流无法再展开（空 `{sample}` 域不得在占位符未绑定时运行），`run`/`dry-run` 会明确失败；`status` 仍会从持久化域报告每条记录的发现完成记录，以及完成列表。

使用 `--timing` 时，规则列表替换为实际耗时视图（最慢优先）：

```
  Completed: 3
  Failed:    0

Rule timings: (top 3, total 45.2s)
  ✓ align (30.1s)  peak 29000/32000 MiB ⚠
  ✓ sort_bam (12.3s)  peak 8100/32000 MiB
  ✓ trim_reads (2.8s)
```

使用 `--json` 时，输出到 stdout：

```json
{
  "command": "status",
  "checkpoint": ".oxo-flow/checkpoint.json",
  "workflow": "/abs/path/pipeline.oxoflow",
  "checkpoint_mtime": "2026-10-11T14:32:07Z",
  "snapshot_age_secs": 118,
  "completed": ["align", "sort_bam", "trim_reads"],
  "failed": [],
  "skipped_by_when": ["qc_report"],
  "staleness": {
    "align": {
      "status": "input changed",
      "detail": "recorded input manifest (paths/size/mtime) no longer matches disk"
    }
  },
  "timings": {
    "align": 30.1,
    "sort_bam": 12.3,
    "trim_reads": 2.8
  },
  "total_time_secs": 45.2,
  "memory": {
    "align": { "max_memory_mb": 29000, "memory_limit_mb": 32000 },
    "sort_bam": { "max_memory_mb": 8100, "memory_limit_mb": 32000 }
  }
}
```

`timings`、`total_time_secs` 和 `memory` 仅在 `--timing` 下出现；`memory` 只列出有采样峰值 RSS 测量的规则。`timings` 排除合成的 `"outputs up-to-date"` 占位基准（规则本次未执行），并保留接管的集群基准（其耗时为实测值）；`total_time_secs` 是所报告计时之和，无任何测量时为 `0.0`。只要能读取文件修改时间，就会出现 `checkpoint_mtime`（RFC 3339，UTC）和 `snapshot_age_secs`——见[快照新鲜度](#snapshot-freshness)。只要工作流文件可加载用于分类**且**至少一条已完成规则会重新运行，就会出现 `staleness`（见[陈旧原因](#staleness-reasons)）。仅当先前发现的样本从 `sample_pattern` 域消失时出现 `orphaned_completions`（见[孤立完成记录](#orphaned-completions)）。仅当检查点记录规则在途、中断或有非终止执行记录时出现 `running`（见[运行中与中断规则](#running-and-interrupted-rules)）。`skipped_by_when` 仅在至少一个 `failed_rules` 条目确实被 when 门禁关闭时出现；判定本身位于检查点文件的 `when_verdicts` 映射，不重复复制到 JSON。

`run_id`、`attempt_id` 和 `attempts` 始终存在，来自检查点旁的[谱系记录](../reference/run-lineage.md)。`attempts` 的每个条目包含 `attempt_id`、`command`、`state`（`succeeded`、`failed`、`running` 或 `interrupted`）、`started_at` 和 `ended_at`（没有结束记录时为 `null`）。对于没有记录的检查点，两个 id 为 `null`，列表为空，文本输出会说明没有记录运行 id。检查点早于其记录时出现 `predates_lineage: true`。记录中有无法读取的行时出现 `lineage_warnings`。

### `--json` 错误契约 {#-json-error-contract}

使用 `--json` 时，无论成功或失败，stdout 始终恰好为**一个** JSON 文档。缺少检查点、文件不可读或检查点格式错误以前会以空 stdout 退出 1；现在会打印共享失败信封并仍退出 1：

```json
{
  "command": "status",
  "checkpoint": "absent-checkpoint.json",
  "errors": [
    {"code": "CHECKPOINT", "message": "failed to load checkpoint from 'absent-checkpoint.json'. …"}
  ]
}
```

如果某次尝试已被记录，但在首次保存检查点之前失败，该信封还会携带上述谱系字段，文本输出也会列出该尝试。

检查点解析/加载失败时 `code` 为 `CHECKPOINT`；消息携带与供人阅读的 stderr 报告相同的细节（包括将工作流文件当作检查点的错误）。因此使用方可在 `validate`、`lint`、`dry-run`、`resume` 和 `status` 间解析同一种文档形状；对无法加载的检查点，[`resume --json`](resume.md#json-output) 报告与 `status` 相同的 `CHECKPOINT` 码。

**零字节或仅空白**检查点会以相同 `CHECKPOINT` 信封被拒绝，而不是报告 `Completed: 0` 并退出 0——它不是“完成了零个工作”的运行，而是尚无运行写入状态的文件。措辞与 [`wait`](wait.md) **逐字**共享（同一句子，无命令前缀）：`the checkpoint at '…' is empty — no run has
written its state there`（`wait` 保持其文档规定的 no-run 退出码 `4`；`status` 退出 `1`）。

读取本身先 stat 且大小受限（`OXO_FLOW_CHECKPOINT_MAX_BYTES`，默认 64 MiB）：路径存在但不是普通文件（FIFO、套接字或设备——打开无写入者的 FIFO 会永久阻塞）时会在打开前拒绝，超过上限的普通文件会在错误中指出其大小和上限——每种都是 `CHECKPOINT` 错误，绝不会挂起或一次读入整个文件。

**clap 级参数错误退出 `2`**，而非 `1`：未知选项、缺少参数值，或约束冲突（例如 `--limit` 不带 `--timing`）会在命令运行前被 clap 拒绝——stderr 给出 clap 诊断，stdout 为空（无 JSON 文档；没有已解析的命令可报告），退出码为 `2`，与 [`run`](run.md#exit-codes) 的约定一致。解析之后的每个检查点级失败（缺失、不可读、格式错误或为空）仍退出 `1`——使用 `--json` 时为上述失败信封。

---

## 检查点文件格式 {#checkpoint-file-format}

检查点文件为 JSON，结构如下：

```json
{
  "checkpoint_format_version": 1,
  "completed_rules": ["trim_reads", "align", "sort_bam"],
  "failed_rules": ["mark_duplicates"],
  "when_verdicts": {
    "filter_cohort_S1": true,
    "filter_cohort_S2": false
  },
  "benchmarks": {
    "trim_reads": {
      "rule": "trim_reads",
      "wall_time_secs": 42.5,
      "max_memory_mb": 1024,
      "memory_limit_mb": 4096,
      "cpu_seconds": 38.2,
      "retries": 0
    }
  },
  "workflow_path": "pipeline.oxoflow",
  "config_snapshot": {
    "min_quality": "20"
  },
  "rule_fingerprints": {
    "trim_reads": "sha256:1a2b3c…",
    "align": "sha256:4d5e6f…"
  },
  "input_manifests": {
    "align": [
      { "path": "trimmed/S1.fq.gz", "size": 48213, "mtime_nanos": 1790300000000000000,
        "hash": "sha256:9f2a…", "remote": null,
        "is_symlink": false, "link_target": null }
    ]
  },
  "output_manifests": {
    "align": [
      { "path": "aligned/S1.bam", "size": 1048576, "sha256": "sha256:7c1d…" }
    ]
  },
  "sample_pattern_domains": {
    "data/{sample}.txt": [
      [["sample", "S1"]], [["sample", "S2"]]
    ]
  },
  "tombstones": {
    "align": ["aligned/S1.bam"]
  },
  "reentries": [
    {
      "round": 1,
      "rule": "discover",
      "group": "batch",
      "samples": ["S4", "S5"],
      "pairs": []
    }
  ]
}
```

`checkpoint_format_version` 是引擎写入每个检查点的磁盘格式标记。如果记录版本**新于**运行引擎，检查点由未来构建写入，本引擎无法证明理解其格式：`status` 仍显示记录列表（检查本就是其用途），但打印信任警告，而执行入口（`run`、`--resume-failed`、`resume`）直接拒绝——见[检查点格式版本](resume.md#checkpoint-format-version)。没有该标记的检查点早于该功能，按兼容处理。

`config_snapshot` 记录有效配置值（敏感键存为 SHA-256 摘要），`rule_fingerprints` 记录驱动[精确失效](run.md#config-changes-and-precise-invalidation)的结构指纹。`when_verdicts` 按规则实例记录 `when` 门禁的运行时判定（`true`/`false`）——用于配置变化重放，并在 `status` 输出中区分 when 跳过与真实失败。`input_manifests` 按已完成规则记录每个解析输入文件（路径、大小、纳秒 mtime，以及不超过 64 MiB 文件的内容哈希），使后续运行检测输入变化。每个条目还携带 `is_symlink` 和 `link_target`（符号链接文件的词法链接目标）——这些仅用于显示：本身绝不影响失效，但符号链接输入每次运行会宣布一次，通过链接看到的大小缩减会在[失效差异](run.md#input-changes-and-manifest-invalidation)中显示为 `(TRUNCATED)`。`output_manifests` 按成功规则记录每个展开声明输出及其大小，对于不超过 `OXO_FLOW_MANIFEST_HASH_MAX_BYTES`（默认 64 MiB）的普通文件还记录 `sha256` 内容哈希——独立于 `--provenance` 记录。`resume` 在复用已完成规则前验证此清单；没有 `sha256` 的条目（超限或非普通输出）未验证。见[输出清单与严格恢复验证](run.md#output-manifests-and-strict-resume-verification)。`sample_pattern_domains` 按声明的 `sample_pattern` 记录文件系统扫描发现的样本（以键排序通配符组合规范化持久化，并跨运行取并集）——该记录使 `status`、`dry-run` 和 `run` 能指出样本文件消失的完成记录。见[孤立完成记录](#orphaned-completions)。`tombstones` 列出 [`temporary`](run.md#temporary-rules-temporary-true) 规则——以及 `transform.cleanup = true` 合并删除块文件的 transform 映射规则——在成功运行后删除的输出。规则保持跳过，直到依赖者再次需要这些输出（随后通过向上级联重新生成）。`reentries` 记录检查点重入贡献（轮次、检查点规则、组、样本、配对），使恢复可确定性重放，并在规则失效时撤销（见[检查点重入](../reference/workflow-format.md#checkpoint-re-entry)）。`running` 是生成子进程时的在途集合（规则子进程启动前写入，每次终止转换时移除）；`interrupted_rules` 是持久化中断标记集合，重启将陈旧 `running` 条目移入其中，使规则部分输出在结算前绝无法通过新鲜度门禁；`rerun_required` 是跳过/剪除规则的临时标记解决后保留的持久化不可信输出否决（规划/新鲜度会咨询，但不纳入 `Running` 显示）。为空时全部省略；见[运行中与中断规则](#running-and-interrupted-rules)。

`rule_runs` 按规则实例记录上次执行尝试实际做了什么：退出码、展开命令、终止 `status`、`skip_reason`、`signal`、`started_at`/`finished_at` 和捕获输出尾部。自 issue #1520 OPT-02 起，内联 `stdout_tail` / `stderr_tail` 是**有界摘录**——每流最多 2 KiB（前 1 KiB + 后 1 KiB，`OXO_FLOW_TAIL_EXCERPT_BYTES`），由 `…` 标记连接——而完整受限尾部（`OXO_FLOW_OUTPUT_TAIL_BYTES`，默认每流 64 KiB）位于检查点旁 `.oxo-flow/rule-logs/` 下的每运行**伴随文件**，由记录的 `stdout_tail_sidecar` / `stderr_tail_sidecar` 引用（相对于工作目录的路径，实例名称百分号编码，例如 `trim%3Afastq.stderr.tail`），并附带精确 `*_tail_sidecar_bytes` 长度。输出可装入摘录的安静规则完全不记录伴随文件；需要完整尾部的 `report` 和 AI 入口通过 stat-first 门禁读取伴随文件，缺失、非普通、截断或超限伴随文件会报告为未知（摘录加明确的不可用说明）——绝不会是空成功。OPT-02 前写入的检查点将完整尾部内联且无伴随文件引用，仍可原样读取。

上述每个键为空时都会从 JSON 中省略——没有 `[config]`、临时规则、when 门禁和重入的最小工作流写入小得多的检查点，仅含 16 个键：`checkpoint_format_version`、`completed_rules`、`failed_rules`、`benchmarks`、`workflow_path`、`workdir`、`env_lock_identity`、`hostname`、`rule_fingerprints`、`rule_fingerprints_no_input`、`rule_fingerprint_fields`、`output_manifests`、`resource_usage`、`rule_runs`、`workflow_content_hash` 和 `workflow_resolved_hash`。逐字段摘要以紧凑的 128 位十六进制形式稀疏存储——只存内容非空的字段，从不存规则名本身——因此 1000 条规则的安静链检查点保持在约 1.1 MB。

---

## 注意 {#notes}

- 检查点文件在 `oxo-flow run` 执行期间自动写入
- `--timing` 读取 CLI 运行记录在检查点中的每规则基准（实际耗时、峰值 RSS）——不涉及独立数据库；Web 发起的运行在 Web 服务数据库中保留自己的记录，其检查点耗时同样可通过运行工作目录下的 `status` 读取
- 使用 `status` 检查长时间流水线进度，尤其是在集群上
- 流水线完成后检查点文件不再更新——它反映最后写入时状态；快照年龄行（JSON 中为 `snapshot_age_secs`）准确说明该写入落后多少
- 无论流水线成功或失败，均以代码 `0` 退出
- `--timing` 输出中的规则按实际耗时降序排列，因此最昂贵规则优先显示
