# `oxo-flow batch` {#oxo-flow-batch}

!!! info "中文翻译说明"
    本页由 coding agent 直接依据英文原文逐页翻译；命令、代码、路径和诊断标识符保持不变。如语义存在疑问，请以英文原文为准；欢迎提交术语或译文修正。

    [阅读英文原文](https://oxo-flow-docs.invalid/latest/commands/batch/)

并行地对多个项执行命令模板。

---

## 用法 {#usage}

```
oxo-flow batch [OPTIONS] <TEMPLATE> [ITEMS...]
```

---

## 参数 {#arguments}

| 参数 | 描述 |
|---|---|
| `<TEMPLATE>` | 带占位符的命令模板（`{item}`、`{stem}` 等） |
| `[ITEMS...]` | 要处理的项（文件、glob 模式，或来自 stdin/文件） |

---

## 选项 {#options}

| 选项 | 短选项 | 默认值 | 描述 |
|---|---|---|---|
| `--jobs` | `-j` | 1 | 并行工作进程数 |
| `--stop-on-error` | `-x` | — | 首次失败后停止 |
| `--file` | `-f` | — | 从文件读取项 |
| `--json-output` | — | — | 以格式化 JSON 输出结果（旧版别名——全局 `--json` 现在驱动相同的输出）。配合 `--dry-run` 使用时，它会将预览的命令以 JSON 形式输出到 stdout |
| `--dry-run` | `-n` | — | 仅预览而不执行 |
| `--workdir` | `-d` | . | 工作目录 |
| `--environment` | `-e` | — | 环境规格 |
| `--generate-workflow` | — | — | 生成 .oxoflow 文件 |
| `--output` | `-o` | batch.oxoflow | 输出工作流文件 |

---

## 占位符 {#placeholders}

| 占位符 | 示例 | 描述 |
|---|---|---|
| `{}` / `{item}` | `s1.bam` | 当前项 |
| `{nr}` | 1, 2, 3... | 从 1 开始的索引 |
| `{basename}` | `s1.bam` | 文件名（不含路径） |
| `{dir}` | `data` | 父目录（无尾随斜杠；裸文件名时为 `.`） |
| `{stem}` | `s1` | 不含扩展名的文件名 |
| `{ext}` | `bam` | 扩展名 |

---

## 示例 {#examples}

### 基本批量执行 {#basic-batch-execution}

```bash
oxo-flow batch "samtools flagstat {item}" *.bam
```

### 使用 8 个工作进程并行执行 {#parallel-with-8-workers}

```bash
oxo-flow batch -j 8 "fastqc {item}" *.fastq.gz
```

### 首次出错时停止 {#stop-on-first-error}

```bash
oxo-flow batch -x "bwa mem ref.fa {item}" samples.txt
```

### 从 stdin 读取（管道） {#from-stdin-pipeline}

```bash
ls *.bam | oxo-flow batch "samtools flagstat {item}"
```

### 使用环境 {#with-environment}

```bash
oxo-flow batch -e "conda: bwa_env" "bwa mem ref.fa {item}" *.fastq.gz
```

`conda:` 形式通过引擎自身的 conda 系列命令构建器进行包装
（参见[环境系统](../reference/environment-system.md#shared-conda-family-lifecycle-create-use-decommission)）。
每个项都会在 `oxo-flow run` 规则会使用的同一环境中运行；对于基于文件的规格，该环境名为 `<yaml name|stem>-<hash8>`。包装器会将环境的
`bin/` 置于 `PATH` 最前面，因此会复用引擎已创建的环境，而不是按手工推导的名称查找。相对规格路径
会相对于 `--workdir` 解析（与 `run` 使用的锚点相同）。裸
环境名（`-e bwa_env`，无 `kind:` 前缀）会按原样使用——
诸如 `r-4.4` 这样的带点名称不会被截断。`mamba:` 会被接受并使用
相同的共享构建器；`pixi:`/`venv:`/`modules:` 会被拒绝，而不是
静默地在主机 `PATH` 上运行该项。

项 shell（`sh -c <template>`）在与 `oxo-flow run` 规则 shell 相同的已清理环境
允许列表下运行：它从空环境开始，
再加上 `PATH`、`HOME`、`LANG`、每个 `LC_*`
变量、`OXO_FLOW_ENV_PASSTHROUGH` 名称，以及
由 `OXO_FLOW_TMPDIR` 派生的 `TMPDIR`/`TMP`/`TEMP` 三元组——绝不包含
操作员的环境。`docker:`/`singularity:` 项只有一处单向例外：包装器正是从这个 shell 运行 `docker run` /
`singularity exec`，因此容器守护进程变量
（`DOCKER_HOST`、`DOCKER_TLS_VERIFY`、`DOCKER_CERT_PATH`、`DOCKER_CONFIG`、
`APPTAINER_*`、`SINGULARITY_*`）会为它重新放行，正如规则
执行器为容器规则放行这些变量一样。参见
[规则执行环境](run.md#rule-execution-environment)。

### 生成工作流 {#generate-workflow}

```bash
oxo-flow batch --generate-workflow "bwa mem ref.fa {item}" *.bam -o align.oxoflow
```

### JSON 输出 {#json-output}

```bash
oxo-flow batch --json-output "samtools flagstat {item}" *.bam > results.json
```

### 试运行预览 {#dry-run-preview}

```bash
oxo-flow batch -n "fastqc {item}" *.fastq.gz
```

### 试运行 JSON 预览 {#dry-run-json-preview}

使用 `--json-output`（或全局 `--json`）时，试运行预览也会
以 JSON 形式写入 stdout。在试运行中，预览就是结果，因此
脚本可以消费将要运行的确切命令，而无需执行
任何内容。无论采用哪种方式，人类可读的预览都保留在 stderr 上，
因此重定向 stdout 始终会得到纯 JSON：

```bash
oxo-flow batch -n --json-output "samtools flagstat {item}" *.bam > preview.json
```

```json
{
  "tool": "oxo-flow batch",
  "dry_run": true,
  "template": "samtools flagstat {item}",
  "total": 2,
  "failed": 0,
  "success": true,
  "results": [
    { "item": "a.bam", "command": "samtools flagstat a.bam", "exit_code": null, "success": true, "error": null },
    { "item": "b.bam", "command": "samtools flagstat b.bam", "exit_code": null, "success": true, "error": null }
  ]
}
```

`results` 条目与执行模式具有相同结构——`exit_code` 和
`error` 为 `null`，而 `success` 为 `true`，因为未运行任何内容。

---

## 注意事项 {#notes}

- 项可以是文件、glob 模式（`*.bam`）或普通字符串
- 输入文件格式：每行一项，忽略空行和 `#` 注释
- 未提供项且 stdin 有数据时，从管道读取
- `{}` 是 `{item}` 的 rush 兼容简写
- `{dir}` 是项按书写形式的父目录，不带尾随斜杠：`data/s1.bam` → `data`，`./data/s1.bam` → `./data`，`sub/a.txt` → `sub`，裸文件名（`s1.bam`）→ `.`
- 环境规格格式：`conda: env.yaml`、`mamba: env.yaml`、`docker: image:tag` 或 `singularity: image.sif`（裸 `-e <name>` 按名称选择 conda 环境）
- 在试运行中，人类可读的预览输出到 stderr；使用
  `--json-output`/`--json` 时，相同预览会以 JSON 形式输出到 stdout
- 生成的工作流会为每个项创建一个规则（`batch_item_1`、`batch_item_2`、...）

## 退出码 {#exit-codes}

- **0** — 所有项均成功。
- **1** — 任一项失败。逐项失败仍会列在
  输出中以及 `--json-output` 的 `results` 数组中。`--stop-on-error`
  （`-x`）还会在第一个失败项处中止批次，而不是
  继续运行其余项。

共享的 CLI 退出码约定（`0`/`1`/`2` 在各命令中的含义）
记录在 [`run`](run.md#exit-codes) 中。
