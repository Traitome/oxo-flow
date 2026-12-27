# `oxo-flow cluster` {#oxo-flow-cluster}

管理集群作业提交与监控。

> **日常路径：** 配置带有 `[cluster]` 块时，`run --profile <NAME>` 会提交给调度器并跟踪作业直至完成——见[集群提交](#cluster-submission-run-profile)。以下命令保留为手动应急出口：用于在提交前检查脚本，或在运行中断后取消/收集作业。

---

## 用法 {#usage}

```
oxo-flow cluster <COMMAND>
```

---

## 操作 {#actions}

| 操作 | 说明 |
|---|---|
| `submit` | 为工作流生成调度器作业脚本——**绝不提交**；由你将脚本（或 `submit.sh` 包装器）交给调度器 |
| `status` | 显示已提交集群作业——存在 `run --profile` 目录时按规则实例显示，`--all` 显示原始调度器视图 |
| `cancel` | 取消已提交集群作业 |
| `logs` | 获取作业日志——依次尝试引擎捕获输出、计费存储、调度器控制器记录 |

---

## 参数 {#arguments}

| 参数 | 说明 |
|---|---|
| `<WORKFLOW>` | `.oxoflow` 工作流文件路径（用于 `submit`） |
| `[JOB_IDS]...` | 提交/运行输出中的集群作业 ID——`status` 省略时列出你的排队作业，提供时精确回答这些 ID。`cancel` 必需 |
| `<JOB_ID>` | 作业 ID（用于 `logs`） |

---

## 选项 {#options}

每个操作都接受 `--backend` / `-b`：

| 选项 | 简写 | 默认值 | 说明 |
|---|---|---|---|
| `--backend` | `-b` | `$OXO_FLOW_CLUSTER_BACKEND`，然后 `slurm` | 集群后端（`slurm`、`pbs`、`sge`、`lsf`、`kubernetes`/`k8s`、`aws-batch`、`gcp-batch`、`tencent-batch`）——SLURM 站点无需输入 |

**显式**值始终验证——`-b slrm` 会失败并提示 `unknown cluster backend 'slrm' — expected slurm, pbs, sge, lsf, kubernetes (k8s), aws-batch, gcp-batch, or tencent-batch (Tencent Cloud Batch)`，不会静默查询 SLURM。默认值仅在完全省略标志时应用。非 SLURM 站点请在 shell 配置中一次性设置默认值：

```bash
export OXO_FLOW_CLUSTER_BACKEND=pbs   # or sge / lsf / kubernetes / aws-batch / gcp-batch / tencent-batch
```

---

## 选项（Submit） {#options-submit}

| 选项 | 简写 | 默认值 | 说明 |
|---|---|---|---|
| `--queue` | `-q` | — | 分区/队列名 |
| `--account` | `-a` | — | 账户/项目名 |
| `--walltime` | — | — | 每个作业的耗时上限（`24h`、`2d` 或 `24:00:00`） |
| `--extra-arg` | — | — | 额外调度器参数，原样传递（可重复） |
| `--singularity-sif` | — | — | 将工作流 singularity pull URI 映射到与计算节点共享的绝对预暂存 SIF 路径：`URI=PATH`（可重复；同一 URI 覆盖 `[cluster.singularity_sifs]`） |
| `--output` | `-o` | `cluster_scripts` | 生成脚本目录 |
| `--target` | `-t` | — | 目标规则 |
| `--module` | — | — | 运行一个 include 模块及其声明输入的生产者（可重复；与 `--target` 取并集）。模块名为 include 的 `name` 字段或文件 stem |
| `--with-dependencies` | — | — | 在 SLURM/PBS/SGE/LSF 上另生成串联作业 ID 的 `submit.sh`；云后端生成的包装器不连接作业依赖，而是立即按计划顺序提交所有作业且无依赖链接。包装器只生成，绝不运行 |
| `--dry-run` | — | — | 相同脚本生成但不生成 `submit.sh`（即使传 `--with-dependencies`）；依赖计划首先说明如何生成 `submit.sh` 或使用 `run --profile` |

`cluster submit` 两种模式都不提交任何内容：默认写逐规则脚本，并在 `--with-dependencies` 时写由你运行的 `submit.sh`；`--dry-run` 只写逐规则脚本且省略包装器。需要实际提交并跟踪作业，请使用带 `[cluster]` 配置的 `run --profile <NAME>`。

计划有规则依赖边但省略 `submit.sh` 时（无 `--with-dependencies`，或任何 `--dry-run`），汇总不会把扁平调度器 glob 当作无条件下一步：它警告手动命令忽略依赖顺序，并指向 `--with-dependencies`（SLURM/PBS/SGE/LSF）或 `run --profile`（云后端的 `submit.sh` 不连接作业依赖）。扁平/单规则计划保留普通 `Submit with:` 提示。

每个**规则实例**写一个脚本：通配符先展开，因此三样本 scatter 生成三个脚本，名称与 `dry-run` 规划的实例匹配。

规则自身 `time_limit` 优先于 `--walltime`。`--extra-arg` 值作为调度器指令原样输出——拼写错误会按原样到达调度器。它们会先经过验证：每个条目非空、不含控制字符或换行，且必须以 `-` 开头（允许内部空格）。`--queue` 和 `--account` 必须是单一 token，不含控制字符、空白或逗号，且不以 `-` 开头。

---

## 示例 {#examples}

### 提交到 SLURM {#submit-to-slurm}

```bash
oxo-flow cluster submit pipeline.oxoflow -b slurm -q work
```

### 提交到 PBS/Torque {#submit-to-pbstorque}

```bash
oxo-flow cluster submit pipeline.oxoflow -b pbs -q batch
```

### 提交到 SGE（Sun Grid Engine） {#submit-to-sge-sun-grid-engine}

```bash
oxo-flow cluster submit pipeline.oxoflow -b sge -q all.q
```

### 提交到 LSF {#submit-to-lsf}

```bash
oxo-flow cluster submit pipeline.oxoflow -b lsf -q normal
```

### 指定队列和账户提交 {#submit-with-queue-and-account}

```bash
oxo-flow cluster submit pipeline.oxoflow -b slurm -q work -a lab-account
```

### 带环境支持提交 {#submit-with-environment-support}

```bash
# If your workflow uses conda environments, the generated scripts
# will automatically include conda activation commands
oxo-flow cluster submit pipeline.oxoflow -b slurm -q compute
```

### 指定耗时上限和站点参数 {#submit-with-a-wall-time-limit-and-site-specific-flags}

```bash
oxo-flow cluster submit pipeline.oxoflow -b slurm -q compute \
  --walltime 24h --extra-arg --exclusive --extra-arg --constraint=haswell
```

### 带作业依赖提交 {#submit-with-job-dependencies}

```bash
# Generate scripts with automatic dependency chain setup
# Creates a submit.sh wrapper script that handles job submission order
oxo-flow cluster submit pipeline.oxoflow -b slurm -q compute --with-dependencies

# Submit the generated wrapper script
bash cluster_scripts/submit.sh
```

包装器通过 `oxo_submit` 辅助函数提交，先捕获裸调度器作业 ID——SLURM 使用 `sbatch --parsable`，SGE/LSF 解析语句——再将其串联到下一作业的依赖标志。依赖按实例连接，因此样本 2 的 `stats` 等待样本 2 的 `align`，而不是等待所有样本。

### 提交指定目标规则 {#submit-specific-target-rules}

```bash
# Only generate scripts for specific rules and their dependencies
oxo-flow cluster submit pipeline.oxoflow -b slurm -q compute -t align -t call_variants
```

### Dry run 模式 {#dry-run-mode}

```bash
# Write the scripts without submitting anything
oxo-flow cluster submit pipeline.oxoflow -b slurm -q compute --dry-run
```

`--dry-run` 仍将每个脚本/清单写入输出目录——打印 `(dry-run) generating … job scripts … nothing is submitted`，最后给出待审查提交行，例如 HPC 调度器的 `sbatch --parsable cluster_scripts/*.sh`（SLURM/PBS/SGE/LSF 为 `.sh`，Kubernetes、AWS Batch、GCP Batch、Tencent Batch 为 `.json` 作业清单）。计划有依赖边时，`--dry-run` 仍省略 `submit.sh`（即使传 `--with-dependencies`），首先说明生成方法——不带 `--dry-run` 并带 `--with-dependencies` 重跑，再执行 `bash cluster_scripts/submit.sh`（已传标志则实际运行时保留）——扁平命令仅作为 `Manual submit (ignores dependencies):` 提供。云后端改为推荐 `run --profile` 进行依赖有序执行，并说明生成的 `submit.sh` 不连接依赖。扁平计划原样打印普通提交行。实际提交和 `--dry-run` 都在计划期拒绝仅集群指令（`checkpoint = true`、`localrule = true`、`scratch = true`），使用共享门禁消息，且发生在创建输出目录（或 `logs/`）或写任何脚本之前（issue #1659）；见[集群提交](#cluster-submission-run-profile)。静态 `when`-false 规则从渲染集合剪除（与 `run --profile` 和 `dry-run --profile` 跳过一致）；生产者位于提交集的延迟 `output_pattern` 使用方模板按模板名保守检查。

### 检查作业状态 {#check-job-status}

在通过 `run --profile <cluster>` 运行过的工作流目录中，`status` 读取最新运行目录（`.oxo-flow/runs/latest`，或 `--run-dir <DIR>`），通过 `jobs/<instance>/job.id` 将每个调度器 ID 映射回规则实例，调度器应答时叠加实时状态，并逐实例打印一行及逐状态计数：

```bash
$ oxo-flow cluster status
Cluster: run .oxo-flow/runs/latest
  completed 12   running 3    pending 47      failed 1
  instance            job      state    elapsed    exit
  align_all_9c4e12  1400_1   running  2:24:11    -
  count_all_6a7d30  1400_2   running  0:12:02    -
  merge_1218          1401_1   pending  -          -
```

`--json` 输出相同文档（`run_dir`、`counts`、`instances[]`）。供人阅读的表格最多 50 行；管道 TSV 和 `--json` 始终携带所有实例。传 ID 或实例名可精确回答——存在运行目录时通过它解析。属于其他运行的 ID 在此模式下不回答；原始调度器视图用 `--all`。

`--all`，或没有运行目录的 checkout，保留原始调度器视图。无 ID 时列出**你的**排队作业——这是普通 `cluster submit` 后最自然的第一个问题。AWS Batch 对每个非终止状态调用一次 `list-jobs`（API 不带 `--job-status` 时只返回 RUNNING 作业）；队列由 `--queue` 或引擎提交默认值指定。GCP Batch 传 `--queue <LOCATION>`，因为裸作业 ID 缺少 `--location` 时无法解析。Tencent Batch 没有按用户/队列列表：无 ID 时命令会说明这一点，而不是打印空表；`cluster status --queue <ZONE> <JOB_ID>...` 通过 `DescribeJobs` 按 ID 回答。引擎自有数组元素句柄不是厂商作业 ID：此按 ID 视图不回答 GCP `{job}:{task}` 句柄（驱动器通过 `gcloud batch tasks list` 结算任务）；Tencent `{job}:{instance}` 句柄解析到基础作业判定。

```bash
$ oxo-flow cluster status --all
Cluster: Executing 'squeue -u alice --noheader -o %i|%T'...
Cluster: 2 queued jobs
  12345: running
  12346: pending
```

已完成作业从调度器计费存储结算：

```bash
oxo-flow cluster status --all 12345 12346
```

### 取消指定作业 {#cancel-specific-jobs}

```bash
oxo-flow cluster cancel -b slurm 12345 12346
```

云后端通过 `--queue` 解析裸 ID：GCP location（`--queue us-central1`）和 Tencent 放置区域（`--queue ap-shanghai-5`，区域为 `tccli` 推导）。AWS Batch 无需选择器。GCP 取消使用 `gcloud batch jobs cancel`（作业记录及 `CANCELLED` 状态仍可查询；`delete` 会擦除记录）。

`cancel --json` 报告命令、作业 ID、成功标志和调度器输出。

### 获取作业日志 {#fetch-a-jobs-logs}

```bash
oxo-flow cluster logs -b slurm 12345
```

存在运行目录时，参数可为调度器 ID 或规则实例名（无运行目录时为调度器 ID）。来源按序尝试：

1. 引擎捕获的 `<workdir>/logs/<instance>.out/.err`——每个渲染作业脚本声明的路径，包括指令带 `%A_%a`（SLURM）/`%I`（LSF）的数组元素；
2. 调度器计费存储（`sacct` / `qstat -x` / `qacct` / `bacct`）；
3. SLURM 的 `scontrol show job <id>`，作业离开队列后读取控制器内存记录。

因优先尝试捕获输出，`cluster logs` 在禁用计费存储的集群上仍可用——`sacct` 失败会继续下一来源，而非结束命令。`--tail N` 仅打印最后 N 行，`--json` 输出 `{job_id, instance, source, logs}`。

云后端按区域或 location 解析裸作业 ID 时传 `--queue`（GCP location 或 Tencent availability zone）；AWS 从 AWS 配置读取区域。

无 `slurmdbd` 的 SLURM 集群上，`oxo-flow run` 结算回退到 `scontrol show job <id>`，读取控制器内存记录（状态 + 退出码；无 Elapsed/RSS/CPU）。SLURM 实时队列将 pending 数组按组报告（`131095_[1-2]`）；该行索引范围与请求元素 ID（`131095_1`、`131095_2` 等）在任意配置数组大小下匹配，因此仍排队的数组实例继续等待，绝不会被误判为离开队列。作业离开实时队列且所有探测均超过盲结算窗口后，按**退出码未知的失败**结算，并打印指明规则的警告——运行结束而非永远轮询，操作者通过规则输出文件核实。

---

## 输出 {#output}

### 基本输出 {#basic-output}

```
oxo-flow v0.38.1 — Rust-native bioinformatics pipeline engine
Cluster: Generating slurm job scripts for 5 rule instances
  ✓ cluster_scripts/fastqc.sh
  ✓ cluster_scripts/trim_reads.sh
  ✓ cluster_scripts/bwa_align_S1.sh
  ✓ cluster_scripts/bwa_align_S2.sh
  ✓ cluster_scripts/bwa_align_S3.sh

Done: 5 scripts written to cluster_scripts
  Warning: this plan has rule dependencies; the manual command below ignores dependency ordering.
  Recommended: re-run with --with-dependencies to generate a dependency-aware submit.sh, then submit with:
    bash cluster_scripts/submit.sh
  Manual submit (ignores dependencies):
    sbatch --parsable cluster_scripts/*.sh
```

### 带依赖输出 {#with-dependencies-output}

```
oxo-flow v0.38.1 — Rust-native bioinformatics pipeline engine
Cluster: Generating slurm job scripts for 5 rule instances
  ✓ cluster_scripts/fastqc.sh
  ✓ cluster_scripts/trim_reads.sh
  ✓ cluster_scripts/bwa_align_S1.sh
  ✓ cluster_scripts/bwa_align_S2.sh
  ✓ cluster_scripts/bwa_align_S3.sh
  ✓ cluster_scripts/submit.sh (dependency-aware submit script)

Done: 6 scripts written to cluster_scripts
  Submit with: bash cluster_scripts/submit.sh
  Or manually (ignores dependency ordering): sbatch --parsable cluster_scripts/*.sh
```

---

## 生成脚本示例 {#generated-script-example}

带 conda 环境的规则在不同后端生成不同脚本（线程/内存来自规则资源；`-q`/`-a` 增加队列/账户指令；`--walltime`——或优先的规则 `time_limit`——增加时间指令，SLURM 为 `#SBATCH --time=`，PBS 为 `walltime=`；每个脚本还固定到运行目录，使相对输出路径留在其中——SLURM 为 `#SBATCH --chdir`，PBS 为正文 `cd`，SGE 为 `#$ -wd`，LSF 为 `#BSUB -cwd`）：

### SLURM 脚本 {#slurm-script}

```bash
#!/bin/bash
#SBATCH --chdir='/abs/path/to/workdir'
#SBATCH --job-name=bwa_align
#SBATCH --cpus-per-task=16
#SBATCH --mem=32G
#SBATCH --partition=compute
#SBATCH --output=logs/bwa_align.out
#SBATCH --error=logs/bwa_align.err

set -e

mkdir -p logs
conda run --no-capture-output -n bwa_env bash -c 'export PATH="$CONDA_PREFIX/bin:$PATH"; bwa mem -t 16 ref.fa reads.fq > aligned.sam'
```

### PBS/Torque 脚本 {#pbstorque-script}

```bash
#!/bin/bash
#PBS -N bwa_align
#PBS -l nodes=1:ppn=16,mem=32G
#PBS -o logs/bwa_align.out
#PBS -e logs/bwa_align.err
cd '/abs/path/to/workdir' || exit 1

set -e

mkdir -p logs
conda run --no-capture-output -n bwa_env bash -c 'export PATH="$CONDA_PREFIX/bin:$PATH"; bwa mem -t 16 ref.fa reads.fq > aligned.sam'
```

### SGE 脚本 {#sge-script}

```bash
#!/bin/bash
#$ -wd '/abs/path/to/workdir'
#$ -N bwa_align
#$ -pe smp 16
#$ -l h_vmem=32G
#$ -o logs/bwa_align.out
#$ -e logs/bwa_align.err

set -e

mkdir -p logs
conda run --no-capture-output -n bwa_env bash -c 'export PATH="$CONDA_PREFIX/bin:$PATH"; bwa mem -t 16 ref.fa reads.fq > aligned.sam'
```

### LSF 脚本 {#lsf-script}

```bash
#!/bin/bash
#BSUB -cwd '/abs/path/to/workdir'
#BSUB -J bwa_align
#BSUB -n 16
#BSUB -R 'rusage[mem=33554432] span[hosts=1]'
#BSUB -M 33554432
#BSUB -o logs/bwa_align.out
#BSUB -e logs/bwa_align.err

set -e

mkdir -p logs
conda run --no-capture-output -n bwa_env bash -c 'export PATH="$CONDA_PREFIX/bin:$PATH"; bwa mem -t 16 ref.fa reads.fq > aligned.sam'
```

内存在 `-R 'rusage[mem=…]'` 和 `-M` 中都输出为显式 KB 数值（`32G` → `33554432`）。LSF 文档规定 mem_spec 的单位为 KB/MB/GB，默认 KB；oxo-flow 内部存储的裸 `32G` 不是有效的 mem_spec。`rusage` 实际决定作业能否落到有空间的主机；多线程规则还会在同一 `-R` 字符串内带上 `span[hosts=1]`。

环境包装自动应用——conda、docker、singularity/apptainer 规则（以及 pixi、venv、模块环境）各获解析器包装器，无环境规则直接运行命令。逐后端包装形式、bash shim 和只读挂载规则统一见[环境包装](../how-to/run-on-cluster.md#environment-wrapping)。

### 依赖感知提交脚本 {#dependency-aware-submit-script}

使用 `--with-dependencies` 时，oxo-flow 生成处理作业提交顺序的 `submit.sh`：

```bash
#!/bin/bash
# Auto-generated dependency-aware submit script
# Generated by oxo-flow

set -e

# Track job IDs
declare -A JOB_IDS

# Submit one script and echo its scheduler job id.
oxo_submit() {
  local out id
  out=$(sbatch --parsable "$@") || return $?
  id=${out%%;*}
  if [ -z "$id" ]; then
    echo "oxo-flow: cannot parse job id from: $out" >&2
    return 1
  fi
  printf '%s' "$id"
}

echo 'Submitting fastqc...'
JOB_IDS[fastqc]=$(oxo_submit cluster_scripts/fastqc.sh)
echo "  Submitted fastqc as job ID: ${JOB_IDS[fastqc]}"

echo 'Submitting trim_reads...'
JOB_IDS[trim_reads]=$(oxo_submit --dependency=afterok:${JOB_IDS[fastqc]} cluster_scripts/trim_reads.sh)
echo "  Submitted trim_reads as job ID: ${JOB_IDS[trim_reads]}"

echo 'Submitting bwa_align...'
JOB_IDS[bwa_align]=$(oxo_submit --dependency=afterok:${JOB_IDS[trim_reads]} cluster_scripts/bwa_align.sh)
echo "  Submitted bwa_align as job ID: ${JOB_IDS[bwa_align]}"

echo 'All jobs submitted successfully!'
echo 'Job ID mapping:'
for name in "${!JOB_IDS[@]}"; do
  echo "  $name: ${JOB_IDS[$name]}"
done
```

不同后端使用不同依赖语法：

| 后端 | 依赖标志 |
|---|---|
| SLURM | `--dependency=afterok:jobid` |
| PBS | `-W depend=afterok:jobid` |
| SGE | `-hold_jid jobid` |
| LSF | `-w "ended(jobid)"` |

四个 HPC 调度器会输出这些依赖链接。云后端（`kubernetes`、`aws-batch`、`gcp-batch`、`tencent-batch`）的 `submit.sh` 不连接依赖——立即按计划顺序无依赖提交所有作业——且头部明确说明；必须强制顺序时使用 `run --profile`。

### SLURM 逐元素数组串联 {#element-wise-array-chaining-slurm}

下游规则恰有一个上游依赖，且两个脚本声明相同直线 `#SBATCH --array=START-END` 范围（通常通过 `--extra-arg "--array=1-N"`）时，包装器逐元素串联：

```bash
JOB_IDS[trim_reads]=$(oxo_submit --dependency=aftercorr:${JOB_IDS[fastqc]} cluster_scripts/trim_reads.sh)
```

`aftercorr` 按索引配对数组元素，因此下游元素 1 在上游元素 1 完成后立即开始，而不是等待整个数组——直线 scatter 链可以获得流水线收益。收益大小取决于负载（随上游耗时离散度、下游任务时长和下游槽位竞争增长）。在单个 SLURM 集群上，20 元素链的单字段试验显示 makespan 缩短，但未提交原始基准产物，因此该观察未经验证，不得解读为普遍加速声明。其他形态保留就绪批次 `afterok` 依赖：扇入（多依赖）、索引范围不匹配、标量↔数组混用或上游非数组。`%throttle` 后缀不妨碍匹配——它限制并发，不改变索引集。

---

## 集群提交（`run --profile`） {#cluster-submission-run-profile}

配置同时带 `[cluster]` 块时，`run --profile` 提交给调度器而非本地执行：

```toml
# profiles/slurm.toml
[cluster]
backend       = "slurm"      # required: slurm | pbs | sge | lsf | kubernetes (k8s) | aws-batch | gcp-batch | tencent-batch
partition     = "compute"
account       = "lab01"
walltime      = "24h"        # a rule's own time_limit wins
max_submitted = 50           # jobs in flight at once
poll_interval = "30s"
extra_args    = ["--exclusive", "--constraint=haswell"]  # verbatim directives
# Operator backend preference (issue #1605): replaces each rule's `prefer`
# and restricts eligibility to these declared backends, in this order.
environment_prefer = ["pixi", "conda"]

[config]
reference = "/data/ref/hg38.fa"
```

`environment_prefer` 是操作者后端偏好列表（issue #1605；后端名与规则 `prefer` 相同，逗号分隔的 `OXO_FLOW_ENV_PREFER` 优先于它）。非空列表会替换每条规则的作者 `prefer`，并将资格限制为按该顺序声明的后端（列出时 `system` 仍合格）。排除规则所有声明后端的列表失败关闭，而不是静默回退。

### 放置策略（`[cluster.placement]`） {#placement-policy-clusterplacement}

`run --profile` 可以按每次提交从操作者声明的池中选择一个分区和节点（issue #1663），而不是把每个作业固定到一个静态分区：

```toml
# profiles/slurm.toml
[cluster]
backend   = "slurm"
partition = "cpu"          # used when placement is off or falls back
account   = "lab"

[cluster.placement]
partitions = ["cpu", "gpu"]            # ordered pool; required
strategy   = "most-free"               # first-fit | most-free | least-allocated
match      = ["memory", "cpus", "gpu"] # request dims that must fit a node
probe      = "auto"                    # or scontrol | pbsnodes | qhost | bhosts
probe_timeout = "5s"                   # per attempt; retries once then falls back
respect_rule_partition = true          # rule resources.partition narrows the pool
fallback   = "profile-partition"       # profile-partition | fail | scheduler
```

每次提交前，引擎探测调度器的归一化节点清单（只读、受 `probe_timeout` 约束，超时后杀死进程组，失败或不完整快照时重试一次），按状态以及 `match` 中的请求维度过滤节点（仅扣除本次运行尚未被调度器反映的在途预留；只有新快照分配完全覆盖预留时才视为已反映），并用 `first-fit`、`most-free` 或 `least-allocated` 选择一个 `(partition, node)`。它通过调度器原生的覆盖标志提交（SLURM `--partition=<p> [--nodelist=<n>]`；PBS Pro/OpenPBS `-q <p> -l` 加脚本资源及 `host=<n>`；TORQUE `-q <p> -l` 加 `nodes=<n>:ppn=<threads>` 及脚本资源；SGE `-q <p> [-l h=<n>]`；LSF `-q <p> [-m <n>]`）。完整的 PBS/TORQUE `-l` 列表保留 mem/gpu/walltime，因为命令行 `qsub -l` 会替换脚本的 `#PBS -l` 列表。放置的 CLI 覆盖优先于脚本指令，包括 `extra_args`；没有 `[cluster.placement]` 时不运行探测，渲染脚本和提交 argv 与之前版本逐字节一致。终止性探测失败在本次运行内缓存 30s，使大规模就绪波次不会重复超时链。

完整契约——验证、各调度器的状态规则、策略与决胜规则、数组行为（每个块一个决策、逐元素检查资源，预留跨正在结算的元素引用计数）、CR_CPU 内存、TORQUE/SGE/LSF 解析、回退模式、可观测性（`status.json`、`events.jsonl`、`cluster status`、检查点 `rule_runs.<rule>.placement`）以及调度器限制——见[工作流格式参考](../reference/workflow-format.md)。放置仅支持 `slurm`、`pbs`、`sge` 与 `lsf`；`CLUSTER_PLACEMENT` 计划期错误/阻断器会在云后端上拒绝它，无效值会在 `run --profile`、`cluster submit`（真实与 `--dry-run`）以及集群路由的 `dry-run --profile` 上失败关闭。静态 `cluster submit` 无法应用逐提交放置，因此它会验证该表，然后拒绝渲染带该表的脚本——请改用 `run --profile`。使用集群路由的 `dry-run --profile` 预览策略和合格池（不探测）；`dry-run --profile <NAME> --resolve-placement` 执行一次只读探测，并打印近似预览（按静态签名分批，上限为 `min(max_array_size, max_submitted)`；不模拟每轮配额/运行时 `when`/结算），以 JSON 中的 `placement.resolved` 数组给出。

配置省略的键回退到驱动器默认值：`max_submitted` 50、`max_array_size` 1001、`poll_interval` 5s（`poll_interval` 接受整秒时长如 `30s`/`2m`，以及毫秒时长如 `200ms`）——完整参数列表以 [`DriverConfig` 表](../reference/execution-backends.md#backenddriver)为准。`extra_args` 条目作为调度器指令原样输出——拼写错误会按原样到达调度器；它们会先经过验证（非空、无控制字符或换行、每个条目以 `-` 开头），profile 的 `partition`/`account` 必须是单一 token（不含控制字符、空白或逗号，且不以 `-` 开头）。放置的命令行覆盖标志优先于这些条目写入脚本的任何分区/节点指令。

```bash
oxo-flow run pipeline.oxoflow --profile slurm

# one-off override of the profile's queue cap
oxo-flow run pipeline.oxoflow --profile slurm --max-submitted 100
```

配置从**工作流自身** `profiles/` 目录查找——没有用户级或系统级配置位置，因此实验室共享的站点配置需复制到每个工作流（或保存在工作流仓库），而非每台机器安装一次。

两个条件必须同时满足：`[cluster]` 块生效，**并且**指定配置名称。仅含 `[config]` 的配置保持本地路径；工作流自带 `[cluster]` 块时，若未传 `--profile`，仍会在本地运行，因此添加该块不会改变既有运行。

通配符展开后规则变为作业，因此 100 样本 scatter 是 100 个作业，依赖按实例串联。运行最多同时提交 `max_submitted` 个作业，跟踪至完成，并像本地运行一样写检查点——`status`、`resume` 和重跑失效行为一致；未变化的第二次 `run --profile slurm` 不提交任何内容。每作业结算时终止判定折入检查点；接受的作业 ID（及数组基础 ID）在提交时记录、结算时移除，因此 `cluster_jobs` 恰好保存崩溃驱动器从未看到完成的提交。驱动器崩溃后仍记录为 `running`/`pending` 的规则由 `resume` 核对——绝不会仅因输出文件存在就信任（被终止作业可能留下部分文件）。

`when` 门禁遵循本地执行器顺序：计划期判定为 false 的规则会从提交集剪除（并主导配置漂移失效）；运行时数据依赖门禁在规则声明的依赖结算后于派发时重新评估（issue #1576、#1627）。派发时 false 记录为 `Skipped` 且不提交调度器作业，其依赖仍运行。评估器故障（条件任务 panic）记录为 `Failed`、退出码 `-1`、无 `when` 判定，依赖保持阻塞；评估中断记录为 `Cancelled`——两者绝不当作 false 条件跳过。必需门禁失败或取消遵循正常必需失败快速中止契约（`--keep-going` 会退出该行为）：派发停止，在途作业取消，运行通过与已结算必需失败相同的必需失败中止/报告路径结束（仍有规则未运行时，终止错误指明失败规则）。取消规则计为失败而非跳过。重新检查读取提交主机上的运行工作目录，因此门禁 consult 的生产文件必须在那里可见（即计算节点写入的共享文件系统）。

运行临时目录（`[engine] tmp_dir` / `OXO_FLOW_TMPDIR`）也进入集群：每个提交作业脚本在规则命令前将 `TMPDIR`/`TMP`/`TEMP` 导出到解析目录。每个脚本置于与本地路径相同的环境允许列表后，因此作业绝不继承提交主机环境；导出烘焙在各作业渲染命令中——位于工作目录 `cd` 守卫之后、环境包装器之外，使包装子进程（`conda run`、`pixi run`、venv 激活）和遵循 `TMPDIR` 的工具都落在临时卷。目录必须存在于节点可见共享文件系统；在提交主机运行启动时创建（与本地相同的快速失败 mkdir），且 `OXO_FLOW_TMPDIR` 覆盖在那里保持逐字绝对路径。独立 `cluster submit` 也遵循相同两个来源并导出到生成脚本——两条提交路径不会漂移。

与 `localrule = true` 和 `checkpoint = true` 一样，`scratch = true` 仅限本地执行器：可运行规则声明它的工作流会在集群路径**计划期被拒绝**（列出每个违规者），而不是让作业在共享工作目录静默运行——工具写固定文件名时会在并发实例间冲突。**相同**的共享计划门禁（issue #1659）在所有集群路由界面以相同可操作消息拒绝这三条指令：`run --profile`、`cluster submit`（实际提交和 `--dry-run` 均如此——在写输出目录或任何脚本/包装器前拒绝），以及路由到集群的 `dry-run --profile`（标记不可运行/非零，JSON `blocked` 中为 `kind: "cluster_plan_gate"`，无 `To execute:` 提示）。违规者按序列出，包括展开/默认的 `sample_pattern` 实例和重入重放实例。延迟 `output_pattern` 使用方模板由 `cluster submit` 和集群路由的 `dry-run --profile` 保守检查（按模板名报告，因为实例仅在生产者运行后实例化）；`run --profile` 则在提交前重新检查每个运行时发现的实例。集群路由 dry-run 还从失效后检查点只读重放持久化 `checkpoint.output_pattern_domains`（已应用配置/输入失效——与 `run --profile` 相同快照），因此重放使用方实例出现在计划中；即使生产者是已完成跳过，非跳过实例也受相同门禁。失效生产者的陈旧域不重放。静态 `when`-false 规则在所有界面均视为不可运行（`cluster submit` 在门禁判断前从渲染集剪除它们及不可达依赖，与 `run --profile`/`dry-run --profile` 一致）。云后端（`kubernetes`、`aws-batch`、`gcp-batch`、`tencent-batch`）应用相同门禁。本地计划和非集群配置继续遵循这些指令。见[临时目录阶梯](../reference/workflow-format.md#scratch-tier-ladder)。

**生命周期钩子：`run --profile` 支持，`cluster submit` 部分支持。** 在 `run --profile <name>` 中，规则级 `pre_exec` 渲染进作业脚本（计算节点、规则正文前快速失败），规则级 `on_success` / `on_failure` 在作业结算时于提交主机运行（`Success` → `on_success`；`Failed`/`TimedOut` → `on_failure`；`Cancelled`/`Skipped` → 均不运行），工作流级 `on_complete` / `on_error` 在终止结果时触发一次（中断选择 `on_error`）。独立 `cluster submit` 只渲染脚本：接受 `pre_exec`（嵌入生成脚本），但在计划期**拒绝**结算钩子（`on_success` / `on_failure`）和工作流终止钩子（`on_complete` / `on_error`），指明违规规则和字段，而非在调度器上静默丢弃。见[生命周期钩子](../reference/workflow-format.md#lifecycle-hooks)。

### 共享卷（`[cluster.volume]`，Kubernetes 与云批处理后端） {#shared-volume-clustervolume-kubernetes-and-cloud-batch-backends}

共享卷声明由 Kubernetes 和三个云批处理后端（`aws-batch`、`gcp-batch`、`tencent-batch`）渲染；HPC 调度器（`slurm`、`pbs`、`sge`、`lsf`）直接看到提交主机的文件系统，在准入时拒绝该声明。默认 Kubernetes 渲染器将运行工作目录（及数组命令目录）作为 `hostPath` 卷挂载到提交主机绝对路径——仅在**单节点/共享文件系统**集群正确。多节点集群的工作目录必须位于每个节点可见的文件系统；在配置中声明一次：

```toml
# profiles/k8s.toml
[cluster]
backend = "kubernetes"

[cluster.volume]
kind = "nfs"              # nfs | pvc | hostpath
server = "10.0.0.9"       # nfs only: NFS server address
path = "/exports/oxoflow" # nfs only: the export — this IS the volume root
mount_root = "/oxoflow"   # optional, default /oxoflow — the in-pod mount
                          # point of the volume root

# pvc shape: kind = "pvc", claim_name = "oxoflow-work",
#            volume_root = "/mnt/oxoflow"   # required: the submit-host
#                                           # directory the claim is mounted
#                                           # at (a PVC has no inherent path)
# hostpath shape: kind = "hostpath", host_path = "/srv/oxoflow"
#                 (volume_root defaults to host_path)
```

**卷根**是卷内容对应的提交主机目录：`kind = "nfs"` 为 NFS 导出（`path`），`kind = "pvc"` 为 claim 挂载点（必需 `volume_root`），`kind = "hostpath"` 为 `host_path`。`mount_root` 是卷根在 Pod 内挂载位置，因此卷内嵌套工作目录保持相对位置：`path = "/exports/oxoflow"`、`mount_root = "/oxoflow"`、运行工作目录 `/exports/oxoflow/lab/rna` 时，Pod 在 `/oxoflow/lab/rna` 看到它。

渲染器处理方式：

- Pod 在 `mount_root`（默认 `/oxoflow`）挂载卷——一个 `oxoflow-shared` 卷挂载替代所有逐运行 `hostPath`。
- 渲染命令中折叠的 `cd '<submit-host-workdir>'` 守卫和每个工作目录锚定绝对路径（docker `-v` 绑定、经展开路径的重定向）在清单渲染时重写到 Pod 内工作目录路径（`mount_root/<workdir relative to the volume root>`）。检查点保留提交主机路径——仅渲染命令映射。
- 数组派发路径同样映射：运行工作目录下命令目录渲染为 `mount_root/<relative-to-volume-root>/cmd.$N.sh`。
- 云计算节点不与提交主机共享文件系统。没有 `[cluster.volume]` 的云规则在供应商代理的默认目录中运行（折叠的 `cd` 守卫被丢弃，而不是因路径缺失失败）；文件输入和输出仍需共享挂载。云**数组**任务要求此声明：其逐索引 `cmd.N.sh` 文件会在每个节点上从命令目录读取，不会上传给供应商，因此没有共享卷的数组会在提交前被拒绝。云渲染器同样映射命令目录，并把每个逐索引命令文件的 `cd` 守卫重写到挂载点。
- `run --profile` 和 `cluster submit` 在类型/字段组合不完整（`nfs` 缺 `server`/`path`、`pvc` 缺 `claim_name` 或 `volume_root`、`hostpath` 缺 `host_path`）、为会静默忽略它的后端声明卷（HPC 调度器——只有 Kubernetes 和云批处理后端渲染它），或渲染时运行工作目录不在卷根下时失败（后者注明两个路径，而非挂错）。

实测证据：双节点 k3s 集群（独立内核）、网络 NFSv4.2 导出、导出内运行工作目录、跨两节点逐元素结算的 Indexed 数组，以及因资源适配强制到第二节点的依赖规则——见 [`kubernetes-multinode-2026-11-26.md`](https://github.com/Traitome/oxo-flow/blob/main/docs/superpowers/audits/kubernetes-multinode-2026-11-26.md)。该演练中 `kind = "nfs"` 已实测合格；`kind = "pvc"` 仍仅渲染测试，`kind = "hostpath"` 保持单节点语义。

### Singularity SIF 映射（`[cluster.singularity_sifs]`） {#singularity-sif-mapping-clustersingularity_sifs}

在文件型 HPC 调度器（SLURM、PBS、SGE、LSF）上，singularity pull URI（`docker://`、`https://` 等）在渲染任何作业脚本前于提交主机解析：引擎考虑镜像源（`OXO_REGISTRY_MIRRORS`，与本地拉取相同重写）拉取到 `<env-cache>/<derived>.sif`（默认 `<workdir>/.oxo-flow/env-cache`，`run --cache-dir`），接受已预暂存在那里的 SIF，并将 `singularity exec '<resolved-sif>'` 渲染进脚本，使计算节点无需 registry 访问。环境缓存目录和映射 SIF 路径必须位于计算节点共享文件系统（作业在那里执行渲染路径）。拉取的 SIF 带 `.source.json` 伴随文件，记录声明 URI、大小和 SHA-256：缓存命中会对每个唯一 SIF/spec 在每次提交时验证一次；无伴随文件的预暂存 SIF 会被接受；摘要/来源不匹配则失败关闭。在一次提交中，不同声明 URI 解析到同一 SIF 路径——包括映射路径与缓存派生路径并存——也会失败关闭：映射目标由操作者显式指定且不作来源记录验证，改变映射不会使已完成规则失效。请移除陈旧缓存项，或使用不同路径/映射。当标签可变性重要时，优先使用摘要固定 URI（`docker://repo/image@sha256:...`）。气隙站点可将工作流声明的 pull URI 映射到计算节点共享文件系统上的绝对预暂存 SIF：

```toml
# profiles/slurm.toml
[cluster]
backend = "slurm"

[cluster.singularity_sifs]
"docker://broadinstitute/gatk:4.4.0.0" = "/shared/sifs/gatk_4.4.0.0.sif"
```

映射键为工作流中声明的精确 `singularity` spec；键必须是 pull URI，值为绝对路径。映射仅在 HPC 调度器接受——非 HPC 后端声明时在提交前失败，而非静默忽略。计划规则实际使用条目时检查文件存在性，本地 SIF 路径在提交时检查，任何解析失败都在提交前中止（失败关闭）。`cluster submit` 从工作流自身 `[cluster]` 表读取 `[cluster.singularity_sifs]`，`--singularity-sif URI=PATH`（可重复）从命令行提供或覆盖条目。`--skip-env-setup`（`run --profile`）禁用提交主机 SIF 拉取：缓存 SIF 缺失时必须预暂存或映射，否则在任何作业提交前失败。Kubernetes 将容器环境渲染为 Pod 镜像（#1388）；云批处理后端不变。见[集群运行 — 环境包装](../how-to/run-on-cluster.md#environment-wrapping)。

### 作业数组 {#job-arrays}

同时就绪且所有调度器可见指令一致（线程、内存、时限、分区、账户、GPU 规范、环境、工作目录）的同模板实例自动归为一个**调度器数组**：

```toml
[cluster]
backend        = "slurm"
max_array_size = 1001   # optional — the scheduler's MaxArraySize; larger
                        # scatter groups are chunked into several arrays
```

- 一次提交替代 N 次 `sbatch`/`qsub` 调用——一个队列条目在内部展开（SLURM `--array=1-N`、PBS `-J`、SGE `-t`、LSF `-J "name[1-N]"`）。
- 数组元素逐项跟踪：逐实例作业目录保持可 grep（`jobs/<instance>/job.sh` + `job.id` + `status.json`）；运行目录 `index.json` 将每个数组索引映射回实例，因此数组不会暴露到面向人类的界面布局。
- 任一指令不同的实例离开该组并作为单作业提交——异质性优雅降级。
- 数组属于传输层：JobRecord 集合、检查点和恢复语义与逐作业提交相同。
- 后端暴露时每元素按自身调度器记录结算——SLURM 元素 ID、Kubernetes Indexed Job 完成索引、AWS Batch 子作业 ID、GCP Batch 任务索引——因此一个元素失败绝不会把成功兄弟标记失败。SLURM 分组排队行（`131095_[1-2]`）按索引范围与请求元素 ID 匹配，pending 元素绝不会被误判为离开队列。PBS/LSF/SGE 和 Tencent Batch 通过此适配器仅报告数组基础 ID；这些元素记录在 `skip_reason` 中注明聚合来源，不带基础级退出码；无计费记录的 Successful 作业记录未知（`null`）退出码而非 `0`。逐后端成熟度标签见[集群运行](../how-to/run-on-cluster.md#supported-schedulers)。

逐元素 `aftercorr` 串联不属于 run 路径切片：下游实例在数组元素完成后按就绪批次提交，正确但不如真正逐元素串联节省队列。上述 `--with-dependencies` 包装器**确实**对直线 scatter 数组逐元素串联（见 [SLURM 逐元素数组串联](#element-wise-array-chaining-slurm)）。

### 运行目录布局 {#run-directory-layout}

每次运行留下可用普通工具浏览的目录：

```console
.oxo-flow/runs/2026-08-17T14-30-05/   # `latest` symlinks to the newest
  events.jsonl                        # append-only submit/complete/fail log
  index.json                          # array index → instance name
  jobs/<rule>/job.sh                  # the exact script submitted
  jobs/<rule>/job.id                  # scheduler job id
  jobs/<rule>/status.json
```

每个 `events.jsonl` 行带 RFC 3339 `ts`，因此日志重建时间线而非仅顺序：

```json
{"ts":"2026-08-17T14:30:05.114Z","t":"SUBMITTED","rule":"align_S1","job":"4812345"}
{"ts":"2026-08-17T15:02:44.907Z","t":"COMPLETED","rule":"align_S1","job":"4812345"}
```

### 已完成作业记录内容 {#what-a-finished-job-records}

作业离开队列时，oxo-flow 读取调度器计费存储（`sacct`、`qstat -x -f`、`qacct`、`bacct`），并将所得写入 `status.json`：

```json
{
  "state": "COMPLETED",
  "job_id": "4812345",
  "command": "bwa mem ref.fa data/S1.fq > aln/S1.bam",
  "submitted_at": "2026-08-17T14:30:05.114Z",
  "finished_at": "2026-08-17T15:02:44.907Z",
  "queue_wait_secs": 65,
  "exit_code": 0,
  "elapsed_secs": 1894,
  "max_rss_mb": 24680,
  "cpu_seconds": 14203
}
```

`queue_wait_secs` 是提交到完成减去调度器自身 elapsed——驱动器从不观察作业启动时刻，因此等待与工作的拆分只能通过减法获得。同一 `elapsed_secs` 就是检查点 `benchmarks.wall_time_secs` 记录值，因此测量运行时间而非运行加排队；`max_rss_mb` / `cpu_seconds` 填入与本地采样器相同的基准字段。

显示多少取决于站点。计费是部署选择：无 `slurmdbd` 的 SLURM 对 `sacct` 返回空，LSF `bacct` 列随版本变化太大不能盲解析，因此 LSF 仅记录状态。存储未报告的字段省略而非猜测——包括 `exit_code`，无法读取真实退出码的失败作业保持缺失，而非默认为 `1`。

输出、工作目录和日志假定位于提交主机与计算节点共享存储。

少数 `run` 标志在此路径被解析但无效——命令逐项警告并继续（逐作业 walltime 来自 `[cluster] walltime` 或规则 `time_limit`，集群并发由 `max_submitted` 控制，失败规则由 `resume` / `--resume-failed` 重新排队而非原地重试）。完整表见[集群标志界面](../how-to/run-on-cluster.md#cluster-flag-surface)。

中断集群运行会取消在途调度器作业：Ctrl-C（或 SIGTERM/SIGHUP）时，驱动器对每个仍在排队或运行的作业调用调度器取消，将每条中断规则记录为失败并带 `interrupted by <SIG...>` skip 原因，持久化到检查点，发出 `--json` 汇总（状态 `failed`）和失败 webhook，并以 `128 + <signal number>` 退出——SIGINT → 130、SIGTERM → 143、SIGHUP → 129——与本地执行器形态相同。中断始终是失败运行，即使每条中断规则都是 `required = false`：绝不报告完成。（无中断的 `required = false` 失败仍退出 0。）信号仅在集群路径监视；本地执行器有自己的（既有）信号处理。

重新附着是 `resume` 功能：检查点记录运行配置/后端/队列和每个接受的作业 ID，均在结算时移除。`oxo-flow resume <checkpoint>` 通过记录配置（或显式 `--profile`）重新附着，轮询记录作业至终止，仅在验证声明输出后接纳成功，记录失败以供正常重跑，调度器无法确认作业时失败关闭。每作业通过其自身记录后端轮询/取消，因此作业跨两个调度器的检查点逐组核对，而非把 ID 发错调度器。`--abandon-jobs` 通过拥有它们的后端取消记录活跃作业，再重跑规则。见 [resume → 集群运行](../commands/resume.md#cluster-runs-re-attach-or-abandon)。

普通 `run` **不是**重新附着路径：`run --profile` 从检查点完成集重新规划并提交未完成内容，因此驱动器崩溃后用 `resume` 而非新的 `run`。`oxo-flow cluster status`（感知运行；`--all` 为原始调度器视图）和 `oxo-flow cluster cancel <JOB_ID>...` 保留为原始检查/清理界面。

### 崩溃安全检查点折入 {#crash-safe-checkpoint-folding}

驱动器在每个作业判定可用时**立即**折入检查点，而非等运行循环结束：提交记录 `running` 执行记录加在途标记，驱动器观察到的每个终止记录立即改写为成功/失败/取消并保存，运行后计费以幂等方式再次折入相同记录。因此运行中崩溃留下真实检查点——已结算作业记录为完成或失败，重启时新鲜度门禁跳过它们，而非重跑输出已存在的规则。两类记录不经过结算钩子：信号中断记录由 run 命令在驱动器返回后折入，短路 Skipped 记录（被失败上游阻塞的规则）完全不折入——resume 重新排队，这是安全方向。这些窗口内硬崩溃仍可能丢失判定，但只会朝同一安全方向：规则重跑，绝不会错误跳过。

重启还必须拒绝信任崩溃时仍在途作业写入的输出：非终止 `running`/`pending` 执行记录使该规则新鲜度门禁失效——重启时引擎重跑，而非把部分输出当完成（见 [run 检查点部分](run.md#checkpointing-and-resuming)）。完全无检查点条目的规则保持历史新鲜度语义。

---

## 注意事项 {#notes}

- `submit` 为指定集群后端生成定制 shell 脚本
- 脚本生成经过 `ExecutorBackend` trait（[执行后端](../reference/execution-backends.md)）——与实时提交路径使用同一渲染层，因此生成脚本与提交脚本绝不会漂移
- 脚本 `--output` 指令引用的 `logs/` 目录在提交时创建（`oxo-flow run --profile` 和引擎实时提交路径均如此）：调度器在作业启动时、脚本正文运行前打开 `--output` 文件，目录缺失会立即使作业失败。自行提交生成脚本（`cluster submit --dry-run` 输出）时请先创建目录
- 工作流资源需求（线程、内存、GPU）自动转换为集群指令
- **自动应用环境包装**——conda、docker、singularity、pixi、venv 和模块环境都在生成脚本中正确包装
- `status`、`cancel` 和 `logs` 主动执行原生集群命令（`squeue`、`scancel` 等）。`status` 捕获调度器输出并解析为每作业一个规范状态（pending / running / completed / failed / cancelled / unknown）；显式请求的 ID 离开队列后回退到调度器计费存储（`sacct`、`qstat -x`、`qacct`、`bacct`），因此已完成作业报告真实最终状态而非“不在队列”。无 ID 列表仅显示活跃（排队或运行）作业——这是调度器自身报告内容
- 提交前确保所需环境（conda 环境、docker 镜像等）在集群节点可用
- SLURM/PBS/SGE/LSF 上规则互相依赖的工作流使用 `--with-dependencies`——它写串联作业 ID 的 `submit.sh`；不用它（或 `--dry-run`）时汇总警告扁平命令忽略依赖顺序。云后端生成的 `submit.sh` 不连接依赖（立即按计划顺序提交所有作业）；依赖有序执行用 `run --profile`

!!! info "中文翻译说明"
    本页由 coding agent 直接依据英文原文逐页翻译；命令、代码、路径和诊断标识符保持不变。如语义存在疑问，请以英文原文为准；欢迎提交术语或译文修正。

    [阅读英文原文](https://oxo-flow-docs.invalid/latest/commands/cluster/)
