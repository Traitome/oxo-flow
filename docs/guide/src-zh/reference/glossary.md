# 术语表 {#glossary}

!!! info "中文翻译说明"
    本页由 coding agent 直接依据英文原文逐页翻译；命令、代码、路径和诊断标识符保持不变。如语义存在疑问，请以英文原文为准；欢迎提交术语或译文修正。

    [阅读英文原文](https://oxo-flow-docs.invalid/latest/reference/glossary/)

oxo-flow 文档使用的关键术语和概念。

---

## 核心概念 {#core-concepts}

### DAG（有向无环图） {#dag-directed-acyclic-graph}

工作流的数学表示：每个节点是规则（任务），边表示依赖。“无环”指没有循环依赖——规则不能通过其他规则链依赖自身。oxo-flow 根据输入/输出文件关系自动构建 DAG。

**示例**：规则 A 生成 `aligned.bam`，规则 B 需要它作为输入，则 DAG 中有 A → B 边。

---

### 规则 {#rule}

工作流中的单个处理步骤。每规则定义：

- **输入**：运行步骤所需文件。
- **输出**：步骤生成文件。
- **Shell/Script**：执行的命令。
- **环境**：使用的软件环境。

**示例**：`bwa_align` 规则输入 FASTQ，输出 BAM。

---

### 工作流 {#workflow}

`.oxoflow` TOML 文件中的完整流水线定义，包含：

- 元数据（名称、版本、作者）。
- 配置变量。
- 默认设置。
- 一个或多个规则。

---

### 通配符 {#wildcard}

如 `{sample}` 的占位符模式，根据输入文件或显式配置展开为具体值。通配符让一个规则模板处理多个样本。

**示例**：`input = ["raw/{sample}.fastq.gz"]` 展开为 `raw/S001.fastq.gz`、`raw/S002.fastq.gz` 等。

---

## 执行 {#execution}

### 拓扑排序 {#topological-sort}

DAG 节点顺序：每个节点出现在依赖它的节点之前。决定执行顺序——依赖必须先于需要它的规则运行。

**示例**：A → B → C 的执行顺序为 A、B、C。

---

### 并行组 {#parallel-groups}

彼此无依赖、可同时运行的规则集合。`-j` 控制并行组中同时运行的规则数。

**示例**：`fastqc` 和 `fastp_trim` 互不依赖时可并行。

---

### 检查点 {#checkpoint}

记录哪些规则已完成的持久记录，使失败后无需重跑成功规则即可恢复。

除规则状态外，还保存配置快照、规则指纹、输入文件清单——引擎每次运行比较它们，使配置、定义或输入文件集变化的规则失效。也记录**墓碑**：`temporary = true` 规则成功运行后（依赖完成后，配置 `[engine]` 磁盘阈值时仅在空闲空间低于 `reclaim_free_disk` 时）输出被删除，后续运行跳过，除非依赖再次需要输出。溯源还记录工作流 git 仓库 HEAD SHA（`workflow_git_sha`）和每个固定 git `[[include]]` 的 checkout 解析 HEAD SHA（`include_resolutions`）——证明运行与恢复间模块内容未漂移。

**文件位置**：`.oxo-flow/checkpoint.json`

---

### 指纹 {#fingerprint}

检查点中记录的规则配置快照、定义和输入清单哈希。每次运行比较当前状态，决定跳过已完成规则还是重新执行。检查点还存储规则定义的逐字段摘要，因此不匹配会注明变化字段（`rule definition changed: <rule> (environment: a.sif → b.sif)`）；本地 singularity 镜像按规范路径、大小和 mtime 标识，而非路径文本（issue #1719）。

---

### 墓碑 {#tombstone}

`temporary = true` 规则成功运行后输出被删除的检查点记录（依赖完成后，配置 `[engine]` 磁盘阈值时仅在空闲空间低于 `reclaim_free_disk` 时）。后续运行跳过，除非依赖再次需要输出。

---

### 内容感知截断 {#content-aware-cutoff}

本地 `run` 的可选策略（`[engine] content_aware_cutoff = true`，默认 `false`）：上游重新运行但写出逐字节相同的输出时，下游规则作为最新跳过。该跳过复用现有的“已是最新”跳过原因（`outputs up-to-date`；控制台行为 `inputs unchanged, outputs up-to-date`），并像其他“已是最新”跳过一样记录：不运行钩子，保留先前的基准数据，被跳过的规则对其下游视为未变化。仅当得到证明时才适用：规则仅因上游重新运行才要运行、每个输入和输出都有仍然匹配的记录内容哈希、规则指纹未变，且跳过并非由规则自身的定义、配置、`when` 结果、`--from-rule`、中断或 `--verify-outputs` 失败所强制。`--rerun` 绕过截断，提交到集群的运行（`run --profile`）忽略该键。参见[内容感知截断](./dag-engine.md#content-aware-cutoff)。

---

### 孤立完成记录 {#orphaned-completion}

检查点仍记录为完成、但当前计划不再包含的规则实例，因为产生它的样本文件已从工作流 [`sample_pattern`](workflow-format.md) 发现域消失。检查点持久化发现域（`sample_pattern_domains`，按声明模式取并集，因此记录跨重跑保留）；`run`、`dry-run`、`status` 与当前磁盘扫描比较，并在附加 `orphaned_completions` JSON 键逐项报告（`rule`、`sample`、`pattern`、`outputs`）。报告绝不删除——陈旧输出仍在磁盘。恢复样本文件清除报告；内容变化时现有输入清单失效会重跑规则。见[孤立完成记录](../commands/status.md#orphaned-completions)。

---

### 可选规则 {#optional-rule}

声明输入缺失可不失败运行的规则。`optional = true` 在**任一**声明输入缺失时跳过；`optional = "any"`（替代输入模式）在**至少一个**声明输入存在时运行，仅全部不存在时跳过。跳过的可选规则无输出，因此需要输出的非可选依赖被阻塞，而非缺文件执行。计划期分类（`dry-run`、`validate --json`）会计入将运行或保留磁盘上仍存在输出的更早规则所声明的输出（精确路径、glob 输入匹配、目录路径或受保护 shell glob 声明；已展开 `{config.*}`），因此对于具体计划生产者，干净树计划与 `run` 一致；`protected_output` 声明是排在其使用方之前的 DAG 生产者声明，通过乐观模式重叠匹配目录过滤器与 glob 输入（`ref/*.secret` 与 `a*` 和 `ref/a*.secret` 重叠）——如果生产者只写入不匹配的具体文件，重叠使用方在运行时仍可能被跳过，而不相交模式被拒绝。普通 `output` 条目是字面文件路径（`data[1].txt` 绝不会声明 `data1.txt`）；包含 glob 元字符的普通输入是 shell glob 模式（`data[1].txt` 匹配 `data1.txt`；转义为 `data[[]1].txt` 可匹配字面文件名），validate/W020 不会把有效 glob 的模式文本标记为字面缺失路径（格式错误的 glob 会一致报告为缺失），且只有 `protected_output` 条目选择启用 shell glob 匹配。被结果为 false 的 `when`、零 scatter 扇出、墓碑删除、可选跳过或被跳过可选链阻塞的非可选规则不满足使用方，且执行器在新鲜度之前运行可选输入门禁（输出新鲜但可选输入缺失仍为 `SkippedOptional`）；除非发生清单失效，否则保留/墓碑 `Skipped` 优先于可选缺失（`ancient` 输入不会使其失效）。保留的 shell glob 声明会展开为具体的现存文件（已删除的同级文件不计入）。带模式的 `input = { path, pattern }` 目录输入（必需或可选）要求存在匹配条目（匹配的目录条目即使为空子目录也算作存在）；过滤器会展开 `{config.*}`，在文件系统遍历和生产者/重叠匹配中均支持 glob 字符类/范围与递归 `**`（任意深度包括零；结尾的 `/**` 匹配直接和嵌套文件，同时要求至少一个组件；以 `/` 结尾的模式匹配目录条目）。递归模式会像 `glob::glob` 一样规范化 `./`、重复的 `/` 和 `/./`，字面前缀（包括方括号转义的字面组件如 `qc[[]1]`）会将遍历剪枝到其子树；会解析为 `..` 的方括号转义拼写（`[.][.]`、`[.].`、`.[.]`）不遍历父目录（只有原始的 `..` 组件才会）。目录输入的路径拼写会为声明路径和字面生产者输出规范化 `.`/`./`、重复的 `/` 和 `/./`；相对根目录输入只匹配严格位于其下的相对输出，空展开输入（例如 `{config.extra}` 默认为 `""`）不贡献边或缺失源要求。遍历会跟随符号链接目录并进行祖先链循环检测（不同别名各自枚举，循环终止；字面根通过循环别名解析到词法祖先的模式会被完全排除），并带警告（按路径去重，范围为进程生命周期；每个 CLI 命令都是独立进程）跳过不可读的子子树以使可读匹配——包括未过滤的 `Dir` 清单文件——保留；不可读的字面根不产生任何匹配（快照/收集会报告根读取错误），而非递归模式保留 `glob::glob` 的 stat 语义，因此 `*/` 可以匹配递归 `**/` 跳过的不可读子目录。非递归模式中匹配到的不可读子目录会在清单收集时被跳过，而可读匹配仍会被记录。未过滤目录输入遵循快照分支语义：真实目录必须可列举，指向目录且可 stat 的符号链接按单个条目接受，在普通文件上声明的 `FilePatterns::Dir` 会被一致视为缺失/被跳过；可列举但不可遍历的目录（例如模式 `400`）仍视为存在，会带警告跳过无法 stat 的子项，并可能记录空清单或不完整清单（尽力而为的变更跟踪）。悬空符号链接和非 UTF-8 名称在所有位置均被排除（包括未过滤的目录扫描和保留的 shell glob 展开），固定目录路径按字面匹配（包括没有 `pattern` 的 `FilePatterns::Dir`）；格式错误的过滤器如 `[abc`、`a**b`，或包含 `/` 的字符类（`ref/[/]`、`ref/[a/b]`）不匹配任何内容且不可解析；受保护输出模式在每条销毁路径上会规范化相同的路径拼写。`validate` 会只读且静默地读取默认检查点以实现墓碑/保留一致性（issue #1667/#1668）。没有必需规则依赖时，跳过视为成功；若因可选上游缺输入跳过，直接或间接（含经 `required = false` 的阻塞中间节点）阻塞必需（`required = true`）非可选依赖，则运行失败（退出 1，`--json` `status: "failed"`，每个阻塞必需规则持久化为失败），而非报告 `completed`。`dry-run` 以不可运行计划镜像该判定，在 `blocked` 中携带 `code: "OPTIONAL_DEPENDENCY"` / `kind: "optional_dependency"`。`required = false` 依赖保持尽力而为，退出 0，但其下游必需规则仍失败。在本地执行器中，自身 `when` 条件在计划期判定为 false 的依赖会在阻塞依赖分类之前被该门禁跳过——它是 when 条件跳过（仅 `skipped`，绝不会是 `blocked` 或失败），而非 `OPTIONAL_DEPENDENCY` 阻断项；在计划期延迟的运行时读取器门禁不会判定为 false，仍受阻塞分类约束。此跳过可选判决**仅本地执行器**：`run --profile` 不评估 `optional_inputs_missing`；其驱动器在提交前剪除计划期门禁关闭的规则（从集群结果计数中省略而非计为跳过），并在派发时运行时 `when` 门禁之前传播失败上游阻塞。见[可选与必需规则](workflow-format.md#optional-and-required-rules)。

---

### 阻塞规则 {#blocked-rule}

因上游依赖失败或因缺失可选输入跳过而未执行的规则。检查点不标记完成；失败/跳过规则的依赖传递阻塞。阻塞规则列于运行失败摘要 `Blocked rules (did not run)`，并在 `--json` 的 `results.blocked` 计数。`dry-run` 将因真正跳过的可选链而被阻塞的必需非可选规则镜像为不可运行计划，其 `blocked` 条目为 `code: "OPTIONAL_DEPENDENCY"` / `kind: "optional_dependency"`（`rule`、`dependency`、`optional_upstream`、`missing`、`message`、`suggestion`）。退出码取决于哪个规则必需及阻塞原因：`required = false` 规则失败保持退出 0（依赖仍阻塞）；因可选上游跳过而阻塞的必需非可选规则失败（退出 1）；被该跳过阻塞的 `required = false` 依赖也尽力而为（退出 0）。在本地执行器中，自身 `when` 条件在计划期判定为 false 的规则会在阻塞分类之前被该门禁跳过，因此是 when 条件跳过而非阻塞规则；在计划期延迟的运行时读取器门禁仍受阻塞分类约束。此判决仅本地执行器——`run --profile` 不评估 `optional_inputs_missing`（issue #1624）；其驱动器在提交前剪除计划期门禁关闭的规则，并在派发时运行时 `when` 门禁之前传播失败上游阻塞。

---

## 环境 {#environments}

### 环境后端 {#environment-backend}

管理软件依赖的系统：

| 后端 | 用途 |
|---|---|
| **conda** | 复杂依赖的生信工具 |
| **mamba** | conda 的快速 C++ 重实现，并行依赖求解 |
| **pixi** | 快速现代 conda 替代 |
| **docker** | 完整容器隔离 |
| **singularity** | HPC 友好容器 |
| **venv** | 纯 Python 工具 |
| **system** | 默认系统 shell——无隔离（未声明后端时） |
| **modules** | HPC 环境模块（Lmod/Environment Modules） |

---

### 环境规格 {#environment-spec}

规则中指定使用哪个环境的声明。

**示例**：`environment = { conda = "envs/bwa.yaml" }`

---

### 环境 YAML {#environment-yaml}

列出包和版本的 conda 环境定义文件。

**示例**：
```yaml
name: bwa_env
channels:
  - bioconda
  - conda-forge
dependencies:
  - bwa-mem2=2.2.1
  - samtools=1.20
```

---

## 工作流格式 {#workflow-format}

### TOML（Tom's Obvious Minimal Language） {#toml-toms-obvious-minimal-language}

`.oxoflow` 使用的配置文件格式。关键特性：

- **表**：`[name]` 定义段。
- **表数组**：`[[name]]` 定义多个条目（用于规则）。
- **键值**：`key = "value"`。

完整语法见 [TOML 规范](https://toml.io/)。

---

### .oxoflow {#oxoflow}

oxo-flow 工作流定义文件扩展名。TOML 格式，定义完整流水线。

---

### `[defaults]` {#defaults}

为所有规则设置默认值（线程、内存、环境），除非覆盖。

---

### `[[pairs]]` {#pairs}

定义实验-对照样本配对，用于肿瘤-正常变异检测等比较分析。

**字段**：

- `pair_id`：配对唯一标识。
- `experiment`：样本名（如肿瘤）。
- `control`：匹配对照（如正常）。

---

### `[[sample_groups]]` {#sample_groups}

将样本组织为命名组用于队列研究。

**字段**：

- `name`：组名（如 "treatment"、"control"）。
- `samples`：样本标识数组。

---

### transform {#transform}

在单规则声明中统一 scatter（split）→ map（process）→ gather（combine）模式的算子。

**示例**：按染色体拆分、逐染色体调用变异、再合并 VCF。

---

## 占位符 {#placeholders}

### `{input}` {#input}

展开为全部输入文件，以空格分隔。

**示例**：`{input}` → `sample_R1.fastq.gz sample_R2.fastq.gz`

---

### `{input[N]}` {#inputn}

第 N 个输入文件（从 0 开始）。

**示例**：`{input[0]}` → `sample_R1.fastq.gz`

---

### `{input.name}` {#inputname}

命名输入文件——`input` 给为内联映射（`input = { reads = "..." }`）。

**示例**：`{input.reads}` → 规则 `input` 映射中 `reads` 条目值。

---

### `{output}` {#output}

展开为全部输出文件，以空格分隔。

---

### `{output[N]}` {#outputn}

第 N 个输出文件（从 0 开始）。

**示例**：`{output[0]}` → `aligned/S001.bam`

---

### `{output.name}` {#outputname}

命名输出文件——`output` 给为内联映射（`output = { bam = "..." }`）。

**示例**：`{output.bam}` → 规则 `output` 映射中 `bam` 条目值。

---

### `{threads}` {#threads}

当前规则线程数。

---

### `{memory}` {#memory}

当前规则内存分配。

---

### `{effective_threads}` {#effective_threads}

声明线程钳制到机器 CPU 数后的工具侧并发。声明值为 HPC 规模标签时用于 `--threads` 等标志；未设置渲染为 `1`。

---

### `{effective_memory_mb}` {#effective_memory_mb}

声明内存钳制到机器总内存后的整数 MB，工具侧堆预算（如 JVM `-Xmx`）。未设置渲染为机器全部内存。

---

### GPU 容量（`--max-gpus`） {#gpu-capacity-max-gpus}

GPU 密集规则的**容量级**本地并发上限，由 `--max-gpus N` 或 `OXO_FLOW_MAX_GPUS=N` 启用（标志优先）。规则需求为 `max(resources.gpu, resources.gpu_spec.count)`，预留 `min(demand, N)`；超容量规则预留整个池并单独运行，每个终止路径（成功、失败、取消）归还预留。未设置或 `0` 保持 GPU 为元数据（默认，带 `W044` 建议）；显式 `--max-gpus 0` 覆盖环境；环境值畸形在本地路径为硬错误。上限仅本地（`run --profile` 忽略标志/环境并警告，不解析环境），逐运行（独立进程不协调），管理**容量 + 尽力设备固定**——每次预留导出最低空闲逻辑索引为 `CUDA_VISIBLE_DEVICES`/`HIP_VISIBLE_DEVICES`（显式 `envvars` 优先）；主机进程后端和 Singularity/Apptainer 可见固定，Docker 不向容器转发。不枚举主机 GPU，不隔离设备显存/计算，也不对忽略变量的工具隐藏设备。

`environment.gpus` 是单独的 docker `--gpus` 透传，不是调度需求。

---

### `{log}` {#log}

规则 `log` 字段路径；展开每实例通配符和 `{config.x}`，自动创建父目录。

---

### `{config.*}` {#config}

`[config]` 段配置变量（普通值、声明默认值或 CLI 覆盖）。

**示例**：`{config.reference}` → `/data/ref/hg38.fa`

---

### `{meta.<column>}` {#metacolumn}

`[[sample_groups]]` shell 命令中的样本组元数据列——组元数据与 `{wildcard.<column>}` 同值。见[规范占位符表](workflow-format.md#grouping-by-metadata-column)。

---

### `{wildcard.*}` {#wildcard_1}

通配符键的每实例绑定——样本组 `metadata` 条目和展开键，语法同 `when`。未绑定键渲染为字面花括号 token。

**示例**：`{wildcard.umi1_pattern}` → 样本组的 `umi1_pattern` 元数据条目。

---

## 输出 {#output_1}

### 报告 {#report}

汇总工作流执行、QC 指标和结果的结构化输出文档（HTML、JSON、PDF）。记录可审计证据（溯源、校验和、环境锁身份、执行状态）；**不**生成变异分类、生物标志物解释或临床结论。

---

### 溯源 {#provenance}

每个输出如何产生的记录：哪些输入、哪个工具、哪个版本、哪些参数。可复现性必需。

---

### 工作流锁 {#workflow-lock}

`oxo-flow lock` 写入的规范 `oxo-flow.lock` 文档（格式 `oxo-flow.lock/v1`），固定工作流内容/解析哈希、元数据契约摘要、`[config]` 快照、include 图和每规则环境身份及声明软件。`oxo-flow lock --check` 用于 CI；`run --locked` 或 `[engine] locked = true` 在漂移时于任何规则执行前 fail-closed。锁是声明输入证据，不是逐位可复现——绝不拉镜像或求解包。见 [`lock`](../commands/lock.md)。

---

### 锁摘要 {#lock-digest}

对排除自身 `lock_digest` 字段的工作流锁文档计算 `sha256:<hex>`。检测手工编辑和损坏（不匹配为 `LOCK-007`）；锁强制运行将其记录到检查点、折入 `workflow_resolved_hash`，并由 `provenance verify` / `provenance attest` 报告。它**不是**签名或外部公证：证明内部一致性，不证明作者身份。

---

### 基准 {#benchmark}

每规则耗时和资源用量数据（wall time、内存、CPU）。

---

## 集群/HPC {#clusterhpc}

### 后端 {#backend}

集群调度器系统：

| 后端 | 调度器 |
|---|---|
| `slurm` | SLURM（SLURM Workload Manager） |
| `pbs` | PBS/Torque |
| `sge` | Sun Grid Engine / Oracle Grid Engine |
| `lsf` | IBM Spectrum LSF |
| `kubernetes` / `k8s` | Kubernetes |
| `aws-batch` | AWS Batch |
| `gcp-batch` | Google Cloud Batch |

---

### 分区/队列 {#partitionqueue}

具有特定特性的集群节点组。作业提交到分区/队列。

**示例**：`-q compute` 提交到 "compute" 分区。

---

### 放置策略 {#placement-policy}

可选的 `[cluster.placement]` 表（issue #1663），让 `run --profile` 在 SLURM、PBS/TORQUE、SGE 或 LSF 上按每次提交从有序池中选择分区和节点。引擎探测调度器的归一化节点清单，按 `match` 中的规则请求维度减去本次运行尚未被调度器反映的在途预留进行过滤，并用 `first-fit`、`most-free` 或 `least-allocated` 选择 `(partition, node)`。数组块取一个决策（元素共享该决策，且预留跨正在结算的元素引用计数）。仅在文件型 HPC 调度器上支持；云后端和静态 `cluster submit` 拒绝它。见[工作流格式](./workflow-format.md#cluster-cluster-execution-profile)。

---

### 放置决策与来源 {#placement-decision-and-source}

放置选择的可观测记录：`{partition, node, source, strategy?, fallback_reason?}`，写入 `status.json`、`events.jsonl`（包括 `PLACEMENT_FALLBACK`）、`cluster status` 和检查点 `rule_runs.<rule>.placement`。这些记录仅存在于配置了 `[cluster.placement]` 策略的运行中；放置关闭时不发出放置对象，也不记录 `rule-partition` / `profile-partition` / `scheduler` 来源。无节点固定时 `node` 为 `"scheduler"`（名为 `scheduler` 的真实节点仍会在内部固定）。`source` 对于策略选择的分区/节点为 `placement`；探测失败/无匹配回退时为 `fallback:profile-partition` 或 `fallback:scheduler`。`CLUSTER_PLACEMENT` 是计划期门禁码（dry-run `blocked` 条目，kind `cluster_plan_gate`，directive `[cluster.placement]`），用于无效放置值和非 HPC 后端。

---

### 放置回退 {#placement-fallback}

探测失败或无节点匹配时 `[cluster.placement]` 的行为：`profile-partition`（默认；既有优先级——规则分区，否则 profile 分区，无节点固定）、`fail`（失败关闭，不提交任何内容）或 `scheduler`（在规则有效池上使用调度器原生多分区/队列列表：SLURM/SGE 逗号列表，LSF 带引号空格列表；PBS 上拒绝）。部分/格式错误快照在回退生效前重试一次，绝不产生部分选择。

---

### Wall-time {#wall-time}

作业被调度器终止前可运行的最长时间。

**示例**：`time_limit = "24h"` → 24 小时 wall-time 限制。

---

### 取消作业 {#cancelled-job}

因必需规则 fail-fast（无 `-k`）失败，由驱动停止（`scancel`/`qdel`/`bkill`）的作业。运行中兄弟作业以此取消时，在 `jobs/<rule>/status.json` 记录终止 `CANCELLED` 和匹配 `CANCELLED` 事件——绝不是提交时 `PENDING`。这种 fail-fast 连带取消是**未完成，不是失败**：本地和集群路径均排除于 `failed_rules`、JSON 失败计数和 `Failed rules:` 列表（issues #498/#1655）。被中断运行的信号停止的作业记录不同：`status.json` 为 `FAILED`、`FAILED` 事件、`JobStatus::Failed` 且 `skip_reason` 为 `"interrupted by <signal>"`——中断绝不报告成功或调度取消。必需规则失败且仍有未运行规则时，运行终止错误指出该失败规则（仅记账报告时有调度退出码）；若所有规则已终止，则按已落定记录计数结束并报告通用 `workflow execution failed`。"driver stall" 诊断仅用于真实计划/依赖不匹配（无记录失败解释搁置规则）。

---

### 执行器后端 {#executor-backend}

可插拔执行适配器（[`ExecutorBackend`](./execution-backends.md)），将引擎静态计划映射到调度器 API——提交、轮询、取消、日志。首个实现面向 SLURM/PBS/SGE/LSF；计划本身与执行器无关，因此 dry-run 预览对所有后端有效。

### 静态计划 {#static-plan}

执行前完全确定的计划：拓扑序、并行组、每规则资源声明和失效集。执行器消费计划，不重新推导。

### 检查点重入 {#checkpoint-re-entry}

有界动态 DAG 机制（[工作流格式](./workflow-format.md#checkpoint-re-entry)）：`checkpoint = true` 规则运行时写 manifest 声明新样本；引擎合并、重新展开规则模板，并在同一运行执行新实例。每轮仍是静态计划；检查点记录轮次，恢复时确定性重放（及撤销）。

### 远程 manifest 条目 {#remote-manifest-entry}

规则输入清单记录的 `s3://` / `gs://` / `az://` 输入内容身份：`(scheme, key, size, etag)`——S3 ETag（原始 hex，可能为复合 multipart 哈希）、GCS `md5Hash` 或 Azure `Content-MD5`（GCS 和 Azure 均 base64）。同大小远程重写与本地内容变化一样使规则失效（[云存储](./cloud-storage.md#content-addressed-invalidation)）。

---

## 诊断码 {#diagnostic-codes}

oxo-flow 每个静态检查都带稳定码，便于工具和你编程分支：

- **`Exx`**——**错误**：工作流被拒绝（`validate` 失败）或标记不可运行。如 `E017`——规则未知键，引擎以此表示“该 TOML 使用了 schema 没有的方言”。
- **`Wxx`**——**警告**：工作流可运行，但检查发现可能错误值得修复（见 `oxo-flow lint`）。

码为三字符：字母 + 补零数字。权威机器可读来源是各命令 `--json`（`validate --json`、`dry-run --json`、`lint --json`）；下表列出当前引擎发出的所有码。

### 验证错误（`validate` / `dry-run`） {#validation-errors-validate-dry-run}

| 码 | 含义 |
|---|---|
| `E001` | 工作流名为空 |
| `E002` | 规则定义未通过引擎验证——如声明 `gpus` 无 `docker` 镜像，或 `output_pattern` 与 `output`/`transform` 组合（互斥） |
| `E003` | 通配符出现在输出但不在输入——引擎无法为实例建键 |
| `E004` | 无效 `memory` / `resources.memory` 规格。解析在诊断层前拒绝不可解析值，因此此码是程序化配置的纵深防御 |
| `E005` | `{config.key}` 引用 `[config]` 不存在的键——出现在命令、脚本/路径字段、hook、`when` 条件、内联 `environment`，或 `[env_groups]` / `[defaults] environment` 规范字段中（环境规范引用的未定义配置键在 `validate` 与 `run`/`dry-run` 计划期门控中报告） |
| `E006` | DAG 构建错误（如环） |
| `E007` | `depends_on` 指向不存在规则 |
| `E008` | `extends` 指向不存在规则 |
| `E009` | 输入路径含 `..`，可能逃出工作目录 |
| `E010` | 规则引用未定义 `env_group`。同码也标记不存在的**绝对**输入文件（缺失*相对*输入为 `W020`——见 lint 表） |
| `E011` | 规则命令匹配危险 shell 模式（破坏性命令类）。递归删除（`rm -rf`/`rm -r`）仅在目标解析到运行工作目录**外**时阻止——流水线可删除自己的输出。`$HOME`/`${HOME}` 操作数引用会被解析（命令作用域绑定优先，其次执行环境）并阻止，除非替换后路径位于工作目录内；无法解析的变量目标失败关闭或响亮警告，而位于声明的绝对 `out_dir` 之下、工作目录之外的删除会以警告放行（见安全模型） |
| `E013` | `checkpoint = true` 规则缺 `checkpoint_manifest`。以警告严重度发出——该字段晚于 `checkpoint = true`，旧工作流继续验证（在 `--json` warnings，不在 errors） |
| `E014` | 检查点规则由 `{sample}`/`{group}`/`{pair_id}` 参数化（不允许） |
| `E015` | 重入声明的 `pair_id` 内容冲突 |
| `E016` | 环境字段含 shell 不安全字符——规格无法渲染为安全 argv；同码也标记重入 `pair_id` 与现有实例名冲突（见检查点重入） |
| `E017` | 规则未知键——通常是外来工作流方言（如 `foreach`、`inputs = {...}`）。硬解析错误；消息指出键并指向工作流格式参考。环境表内已知 `container` 误用给上下文提示：镜像应声明为 `environment = { docker = "image:tag" }` 或 `environment = { singularity = "docker://image:tag" }` |
| `E018` | `when` 使用未识别裸标识符（如 `params_mode == 1`）——求值器对其失败关闭（自 issue #1717 起该条件求值为 false，规则不运行，而不再把该原子视为 true）。配置键应写 `config.key`（或带花括号的 `{config.key}` / `{wildcard.key}` 形式，作为任一侧的比较操作数、`len(...)` 内或整个真值项 — 自 issue #1717 起被接受），或用引号字面、`{...}` 占位符或内建函数。`run`/`dry-run` 在计划期以 “workflow has invalid when conditions” 标题失败 |
| `E019` | 竞争选择候选的规则环境规格文件（本地 `conda`/`mamba` YAML 或 `pixi` manifest）不存在，或支持的 conda YAML 无依赖（issue #1649：首个主机可用候选，或均不可用时的每个合格候选；排除/未用回退不报告）。`validate` 和 plan/dry-run 预检与静态输入存在性检查相同；`run` 在执行任何内容前失败 |
| `E020` | `[wildcard_constraints]` 条目无效正则（如不可能范围 `[z-a]+`）。TOML 配置解析时拒绝，因此此码为程序化配置纵深防御——运行与计划期扇出和运行时投影相同的共享编译助手，使 validate 错误与 run 错误逐字节一致 |
| `E021` | 规则输入/输出使用 Snakemake 风格内联通配符约束（如 `{sample:[A-Z]+}`）。引擎语法仅 `{name}`——带 `:` 花括号组绝不解析为通配符，保持字面，工具在看似有效路径失败。约束应放 `[wildcard_constraints]` |
| `E022` | 规则无可运行命令：`shell` 缺失/空/纯空白且无非空 `script`。`E002` 认为 `shell = ""` 字段存在，引擎运行时跳过（"no shell or script defined"）——此码使其成为硬验证错误。`transform` 规则豁免（命令在 `transform.map`/`transform.combine`）。经典触发是导入 Nextflow process 未捕获 `script:` 块 |
| `E023` | 扇出域静态退化，工作流会规划零实例或字面占位符却报告成功。包括：`[[rules.scatter]]` 空值域（`values = []`、无 `values_from` 或解析为空）或空 `variable`；`transform` 规则 `split.by` 空/缺失、完全无 split 源、`split.values_from` 空列表、`split.n` 为零/负/非整数/超过 100,000 实例上限。不可解析 `config.<key>` 留给展开（CLI `--arg` 或父 include 可提供）；`sample_pattern`/`split.glob` 零匹配是数据依赖计划期错误，不是 E023。相同输入在展开时也使 `run`/`dry-run` 硬失败 |
| `E024` | 规则引用在当前界面永远无法替换的引擎保留占位符。包括：无 `log =` 的 `{log}`/`{log[0]}`；N > 0 的 `{log[N]}`（即使声明 `log =` 也只替换 `{log}`/`{log[0]}`）；无内存的 `{memory}`；transform combine shell 外的 `{chunks}`；无来源的 `{values.<name>}`——无声明 `[[values]]` 表、配对/组元数据列或 `sample`/`group`、`input_groups` 键，或真实使用方上发现的 `output_pattern` 通配符。scatter 变量仅绑定裸 `{variable}`（scatter 仅通配符），故 `{values.<scatter_variable>}` 为 E024；`envvars`、字符串参数和 `benchmark` 路径也不接受 values 命名空间展开，因此即使有声明表或绑定组合名，其中的 `{values.<name>}` 仍为 E024。无声明表的裸 `{name}` 可能是合法 shell 花括号程序（如 `awk '{print $1}'`），保持字面；`validate --as-include` 仅跳过父依赖 values 命名空间子类（片段可引用宿主绑定）；非展开界面变体在片段中仍失败，因为宿主无法绑定。扫描镜像执行期门禁界面——shell、脚本路径、生命周期钩子、`log`/`benchmark`、transform map/combine shell——加 `envvars`、经 `{params.<key>}` 插值的字符串参数、经 `{input}`/`{input[i]}`/`{input.<key>}` 插值的输入模式，以及输出路径（保留 token 绝不渲染，声明无法修复）。`when` 绝不标记；输入模式仅在渲染命令插值时标记。与保留 token 同名的扇出通配符在展开时绑定并抑制 E024，但仅当规则扇出的**每个**组合都绑定：仅部分 `[[sample_groups]]`/`[[pairs]]` 条目声明的元数据列不豁免缺失实例（豁免跟随实际物化组合，含逐规则 `when` 过滤）。`validate`/`lint` 报 E024 错误；`run`/`dry-run` 在构建 DAG 前以计划期门禁应用同一检测器（其合并配置含 profile 默认，validate 如 E005 无法看到）。`strict_placeholders` 逃生口仍在执行时优先：`[engine] strict_placeholders = false`（或 `OXO_FLOW_STRICT_PLACEHOLDERS=0`）将计划期门禁降为警告，执行器门禁仅警告——但输出路径中的裸保留 token（`{log}`、`{memory}`、`{chunks}`、`{threads}`、`{effective_threads}`、`{effective_memory_mb}`、`{input}`、`{output}`）被无条件输出路径门禁拒绝，因此计划期门禁仍失败关闭 |
| `E025` | 规则声明的 `script` 文件不存在（相对工作流目录，先展开 `{config.*}`）。候选为执行器运行文件——裸首 token 或解释器引导声明脚本参数（`python scripts/x.py`、`bash scripts/x.sh`、`/usr/bin/env python scripts/x.py`，含 `/usr/bin/python3`、`python3.11`）；独立值标志（含 Julia/Ruby 选项）连值消费；普通 `R` 的 `--file=FILE`/`-f FILE` 指脚本（`Rscript` 不支持；`Rscript --file FILE` 将 FILE 视为位置脚本）；内联/模块形式（`bash -c`/`-lc`、`python -c`/`-Bc`/`-m`、`perl -e`/`-ne`）无脚本文件；首 token 带路径且共享解释器基名（`scripts/R`、`scripts/env`）视为裸脚本，除非路径像解释器位置（`bin`/`shims` 或 `/opt`）。运行时同脚本参数锚定工作流目录，解释器前缀和参数不变。shell 展开 token（`$PWD/…`、`~/…`、`$VAR`、反引号、未加引号通配符）、无可识别脚本形式（`python -m module`）和 `scratch = true` 规则相对脚本（锚定运行工作目录）跳过，不硬失败；shell 引号/转义字面路径（含空格括号）作为单词解析并按静态路径检查（`$`、反引号、`{...}` 即使引号内仍动态）；提及通配符的 `when` 不静态跳过（逐实例判决），同 lint W045。缺失静态脚本确定性阻止规则，因此 validate 硬错误（与缺失 pixi manifest 的 E019 同严重度）；lint 镜像为 `W045`，`--as-include` 像 E019/W020 跳过。`test --deep` 将脚本存在性留给 D001（也扫描 shell 解释器调用并相对工作流目录解析 `script =`），因此组合验证跳过 E025 |
| `E026` | 环境后端规格歧义或无效（issue #1605）。规则有效环境（或 `env_groups`/`[defaults]`/`[[references]]` 环境）声明多个可运行后端而无非空 `prefer = [...]`；`prefer` 含未知/重复后端；`prefer` 未命名任何声明后端且非 `system`；`modules` 与其他后端组合；或操作员偏好（`OXO_FLOW_ENV_PREFER`/`[cluster] environment_prefer`）排除规则/引用所有后端。修复为单后端或显式顺序如 `prefer = ["pixi", "conda"]`（首个主机可用候选胜出，回退 opt-in）。`run`/`dry-run`/`cluster submit` 和锁生成/`run --locked` 在构建 DAG/脚本前以计划期门禁应用；`env list <workflow>` 应用同一静态/操作员 E026 门禁，文本和 `--json` 均 fail-closed；解析器所有入口对配置错误以同一诊断 fail-closed |
| `E027` | `[ai]` 数值设置超出允许范围（issue #1702、#1703）。`[ai] max_retries` 必须是 0 到 100 之间的整数——负值过去会回绕为极大的无符号轮数预算，更大的值会被拒绝而非静默钳制；`[ai] temperature` 必须是 0 到 2 之间的有限数字，因此 `nan`、`inf` 和超范围值在配置边界被拒绝，而不会到达提供商请求。检查在工作流解析时运行（先于命令自身的检查），因此 `run`、`dry-run`、`validate`、`lint` 以及其他每个加载工作流的命令都以相同消息失败；CLI `--ai-max-retries` 标志在 0-100 之外同样被参数解析拒绝。代理循环将解析后的预算 `0` 钳制为一轮，确保首次提供商调用仍会发起 |

### 元数据契约发现（`META-*`） {#metadata-contract-findings-meta-}

工作流有每样本元数据表或声明 `[workflow.metadata_schema]` 时，由 `validate`、`lint`、`dry-run` 发出并由 `run` 强制执行。稳定、行级、按 `(code, row, column, id)` 排序，暴露于 `--json` 的 `metadata` 数组。错误使验证失败（也使 `lint` 失败，退出码 1，计入 `error_count`/`passed`），警告不会。只有声明 schema 时 `META-001`–`META-008` 和 `META-012` 才是错误；无 schema 时表自由形式，均为警告（依赖 schema 的 `META-001`、`META-002`、`META-004`–`META-007`、`META-012` 完全不能触发）。字段语义见[元数据契约参考](./workflow-format.md#metadata-contract-workflowmetadata_schema)。

| 码 | 含义 |
|---|---|
| `META-001` | 元数据表头/行缺必需列 |
| `META-002` | 行中必需列无值（`row` 为从 1 开始的数据行） |
| `META-003` | 元数据 id 重复——报告后出现行并指出首次行 |
| `META-004` | 声明 `unique` 的列值重复 |
| `META-005` | 值不在声明 `enum` 内 |
| `META-006` | 值不匹配声明 `regex`（或正则声明本身无效） |
| `META-007` | 值不是有效声明 `type`（`integer`/`float`/`boolean`） |
| `META-008` | 配对冲突：`experiment == control` 或 `pair_id` 重复 |
| `META-009` | 配对实验/对照样本无元数据行——严重度随 `coverage`（`off`/`warn`/`error`） |
| `META-010` | `[[sample_groups]]` 成员无元数据行——严重度随 `coverage` |
| `META-011` | 元数据行 id 不在任何样本组和配对域内（pair id/实验/对照计为域 id）——严重度随 `coverage` |
| `META-012` | 列未声明且 `allow_extra_columns = false` |

### Lint 警告（`lint`） {#lint-warnings-lint}

| 码 | 含义 |
|---|---|
| `W001`/`W002` | 工作流缺 `description`/`author` |
| `W003` | 规则缺描述 |
| `W004` | *(info)* 规则有 shell 命令但无 `log` 文件——stdout/stderr 仍捕获进作业记录 |
| `W005` | 规则使用 >8 线程但无 `memory` |
| `W006` | *(info)* 规则名含连字符——建议 snake_case（下划线） |
| `W007` | *(info)* 叶规则（无依赖者）可标记 `target = true` |
| `W008` | *(info)* 规则未声明环境——在裸系统 shell 运行 |
| `W009` | 规则使用 >32 线程但无 `memory`——高线程作业通常需大量内存 |
| `W010` | 规则有 `checkpoint = true` 但无输出文件 |
| `W012` | 规则有 `retries` 但无 `retry_delay`（立即重试） |
| `W013` | *(info)* 规则有 `on_failure` 钩子但无 `retries`——钩子在首次失败运行 |
| `W014` | `depends_on` 引用未知规则 |
| `W015` | 规则 `extends` 未知基规则——`validate` 以 `E008` 报告同一条件 |
| `W016` | Conda/pixi 规格不是 lockfile——构建可能不可复现 |
| `W017` | 输入路径为绝对路径 |
| `W018` | 输入路径引用家目录 |
| `W019` | 规则执行命令但未声明输出 |
| `W020`/`W021`/`W022` | 缺失相对输入文件（`W020`），或 `pre_exec`/`on_success`/`on_failure` 钩子含危险模式。目录输入（尾 `/`、尾 `/.`、无扩展名路径、末组件为未知文件扩展名的路径，或声明 `{ path, pattern }`）在任一上游声明其下输出时不视为缺失；使用方自身写回输出不计，除非上游也声明共享路径。没有匹配条目的带模式目录会报告 `input directory '<path>' (pattern '<filter>') is missing or has no matching entry`，而不是声称文件缺失；缺失的普通目录形状输入（尾 `/`、尾 `/.`、无扩展名或未知扩展名）同样使用 `input directory '<path>' does not exist` 措辞，并且 `run`/`dry-run` 缺失源拒绝会对未过滤的 `Dir`、普通文件上的 `Dir` 和普通目录形状使用相同的目录措辞。`W021` 也标记引用其他规则输出却无排序边（`depends_on`）的 `script` |
| `W023` | Shell 命令使用标记惯用法（`$()`、反引号、`rm -rf`、`chmod 777`、`eval`、curl-pipe-shell）——每命令聚合一条；生信脚本常见，确认是否有意 |
| `W024` | 通配符无声明来源——运行时保持字面。Shell `${VAR}` 参数展开不是通配符（shell 界面用执行期门禁的 shell 感知扫描，路径界面保留普通扫描）。`validate` 也呈现（警告，退出 0），因此 validate → dry-run → run 首门禁不静默 |
| `W025` | 规则体旧 `threads =`/`memory =` 键（应用 `resources.`） |
| `W027` | `when` 引用无可绑定通配符——求值 false |
| `W028` | Docker 镜像未完全限定（相对 docker.io 解析） |
| `W029` | `len(config.x)` 与非数值比较（仅限 lint：比较求值为 false 并剪除规则——绝不中止运行） |
| `W030` | `when` 中 `regex_extract` 畸形——`run`/`dry-run` 在计划期以 “workflow has invalid when conditions” 标题失败 |
| `W031` | 生产者有 when 门禁，使用方却无条件展开输出 |
| `W032` | 配置键看似秘密但未声明 `sensitive` |
| `W033` | 两规则写同一输出路径（同模板不同通配符名也算）——后者静默覆盖前者 |
| `W034` | `{input[N]}`/`{output[N]}` 索引越界，或命名 `{input.key}`/`{output.key}` 未声明——渲染字面花括号，工具在看似有效路径失败 |
| `W035` | 命令读取 shell glob（如 `cat stats/*.count.txt`）而规则无输入——glob 由 shell 运行时展开，不创建 DAG 依赖，规则可能在文件存在前运行 |
| `W036` | 规则声明 `input_function`，但引擎不做动态输入解析——字段解析并往返却绝不调用，输入列表保持声明原样（函数名不会在运行时填充） |
| `W037` | `resource_hint` 设置 `runtime` 或 `io_bound`——两者解析但无使用方；当前调度器仅用 `input_size` 和 `memory_scale` |
| `W038` | 规则设置 `format_hint`——解析但无使用方；当前引擎不做格式专属 I/O。`pipe` **不**标记（#997 起选择 `staging_mode = "stream_fifo"`） |
| `W039` | 点分 `{namespace.key}` 使用未识别命名空间（如 `{metadata.batch}` 而非 `{meta.batch}`）——token 绝不替换，工具收到字面花括号 |
| `W040` | 规则无可运行命令——`shell` 缺失/空/纯空白且无非空 `script`；引擎运行时跳过。`E022` 的 lint 镜像；`transform` 规则豁免 |
| `W041` | 规则无绑定来源却引用样本域（`{sample}`、`{group}`、`{meta.<column>}`、`{wildcard.sample}`、`{wildcard.group}`）——规则运行一次且 token 未绑定（执行期门禁拒绝）。在 `input`/`output` 绑定域（唯一键控 `{meta.*}` 输出引用或单行常量表也可绑定）、声明来源（`sample_pattern`/`pairs_pattern` 声明无数 Data 也计数），或 `singleton = true` 抑制有意单实例 `{meta.*}` 读取的 lint 诊断（运行期门禁仍要求可解析值）。即使 singleton，`{sample}`/`{group}` 仍标记 |
| `W042` | *（`validate` 发出，`lint` 不发）* `[[sample_groups]]` 的 `samples` 列表为空。从 E023 降级（issue #1153 审阅）：队列可运行时 `--samples @sheet.tsv` 提供，因此 validate 警告，无域绑定时 `run`/`dry-run` 仍 fail-closed。修复为列出样本、移除组或运行时提供队列 |
| `W043` | *（`lint` 发出）* 规则选择的 `[env_groups.<g>]` 为空——`resolve_environment` 返回空组（按 issue #1210 仍优先于规则内联 `environment` 和 `[defaults] environment`），规则静默在 `system` 运行，组名却看似隔离环境。修复为填入后端（conda/mamba/pixi/docker/singularity/venv/modules）或移除 `env_group` |
| `W044` | *(info；`lint` 发出)* 规则声明 `resources.gpu` 或 `resources.gpu_spec.count > 0`。GPU 默认不是本地调度约束——本地执行器视为元数据，不门禁派发，不串行化 GPU 规则（规则开始也警告）。仅建议，因此 `lint --strict` 不会使集群目标工作流失败。本地强制 opt-in：`--max-gpus N`/`OXO_FLOW_MAX_GPUS=N` 启用容量池（需求 `max(gpu, gpu_spec.count)`，预留 `min(demand, N)`；显式 `--max-gpus 0` 覆盖环境），或声明 `[resource_groups.<pool>]` 并经 `resources.groups` 消费。集群映射因后端而异：SLURM/PBS/SGE 优先 `gpu_spec`（回退 `resources.gpu`）；LSF 仅读 `resources.gpu`（仅 `gpu_spec` 规则警告且无指令）；Kubernetes/AWS Batch 优先 `resources.gpu`（回退 `gpu_spec.count`）；GCP Batch 和 Tencent Batch 不映射 GPU |
| `W045` | *（`lint` 发出）* 规则声明的 `script` 文件不存在——执行时确定性失败。`E025` 的 lint 镜像（同一共享解析器、`{config.*}` 展开、动态/`scratch` 跳过）；`validate` 以硬错误报告 |
| `W046` | *（由 `validate` 和 Web `POST /api/pipelines/validate` 在 `warnings[]`、提供工作流目录的 `lint`、`dry-run` 在 stderr `Output symlink warnings:` + JSON `output_symlink_warnings[]`，以及本地规则完成/复用和集群计划复用/落定/采用的运行时警告发出）* 工作流/工作目录基下已存在的具体声明输出路径是目标绝对或含 `..` 的符号链接（且路径词法包含——绝对/`..` 输出绝不检查 W046，留给格式诊断：lint 对绝对输出报 W017、对 `..` 输出报 E009；validate 对 `..` 报 E009 但不呈现 W017；dry-run 两者均不发；不遍历中间符号链接）。本地 CLI/Slurm 验证仅在目标存在时跟随——悬空目标作为缺失声明输出失败——但传输结果树（bundle 提取、`oxo-flow pull`、Web 远程集群拉取）拒绝绝对/`..` 目标并使整个提取失败，Web 文件服务/目录 zip 下载绝不跟随符号链接。无 `..` 的相对树内目标原样通过归档提取，但 Web API 仍不服务或下载。预检界面跳过通配符/`output_pattern` 模板（如 `results/{sample}.bam`）和 `scratch = true` 规则；新运行创建的符号链接执行前不可知，因此提取/服务边界报告违规成员、目标、策略和修复（Web files API 为 `415 NOT_REGULAR_FILE`）。修复为将声明输出写为普通文件（复制或 reflink 目标），或仅关心归档传输时使用无 `..` 组件的相对树内符号链接。见[符号链接输出策略](../how-to/run-on-cluster.md#symlink-outputs-policy) |
| `W047` | *（通配符/运行时 `output_pattern` 展开警告；`dry-run`/`run` 以结构化 `plan_warnings` 呈现，不是 `lint`/`validate` 诊断。任何展开通配符的命令——`validate`、`lint`、`touch`、`dry-run --samples` 等——也可能打印一次核心 tracing 行，重复展开去重，每次展开最多 100 条不同警告）* 每实例 `when` 条件（`wildcard.<key>` 或 `{meta.<column>}`）因引用尚不能决定的运行时文件原子而被丢弃——典型为 `file_exists('results/reference/.long_contig.flag')`，其 flag 由生产者规则运行中写入；或对陈旧 pending 输出的运行时读取（`wc_lines`/`reads_count`/`file_size`/`regex_extract`/`json_value`），含通配符生产者输出。警告指出规则、`wildcard.*` 和 `meta.*` 上下文（去重时保持区分）、作者条件、展开具体路径和声明匹配输出的规则（`produced_by`）。Pending 输出和 `produced_by` 匹配域值展开后的**具体实例**输出（样本组、配对、`[[values]]`、scatter），绝非原始模板：仅 `S1` 的 `out/{sample}.txt` 产生 `out/S1.txt`，因此 `out/summary.txt` 既非 pending 也不归因生产者。`!file_exists(...)` 下缺失目标已由不存在满足，绝不提供预创建；相反 `!` 下陈旧 pending 输出读取（如 `!(wc_lines('counts.txt') > 100)`）以 pending-output 措辞报告，说明生产者运行中再生，不提供预创建/`touch` 修复。普通缺失目标变通：规划前预创建正向文件、安排输入使其存在，或用计划期值（`config.*`、`wildcard.*`、`{meta.*}`）替换运行时文件项。运行中实例化时丢弃的运行时 `output_pattern` 使用方以运行时阶段措辞（`during runtime output_pattern instantiation`）发同一警告，`run --json` 携带。运行中产生的 flag 不能重新准入已丢弃实例；无警告时互补孪生规则可能运行时跳过并无输出。规则级 pending 检测也使用具体实例输出。非通配符规则级 `when` 不从计划过滤，绝不发 W047。存在于 stderr 和附加 `plan_warnings` JSON 键（`dry-run --json`、`run --json`） |
| `W048` | `when` 中 `json_value` 畸形（参数不是两个、字段为空、字段以 `/` 开头，或 `~` 不是 `~0` 或 `~1`）——`run`/`dry-run` 在计划期以 “workflow has invalid when conditions” 标题失败 |

Schema 检查码（`S001`–`S007`）来自原始文件 schema pass，经 `oxo-flow lint` 可达（`validate` 只报解析级错误）：`S001` TOML 语法无效，`S002` 缺 `[workflow]`，`S003` 缺工作流名，`S004` `[[rules]]` 畸形，`S005` 规则条目不是表，`S006` 未知顶层段（对照解析器 E017 白名单——文档段绝不标记；解析配置无法保留未知键，因此 S006 是用户实际能触发的 schema 码）。`S007` 在 `[workflow].format_version` 存在但无法识别时警告；`S008` 是秘密扫描警告：原始文件中 token 形状模式（[安全](security.md)）；与整个 S 系列一样，仅经 lint pass 到达用户。

当前完整列表和建议最好从命令读取：`oxo-flow lint --json` 打印每个码及消息和建议（见 [lint](../commands/lint.md)）。AI 草稿门禁失败时错误反馈给模型纠正（[AI CLI](../commands/ai.md)）；纯机械类先运行确定性修复，再花模型轮次。

### 深检查发现（`D001`–`D006`） {#deep-check-findings-d001d006}

由 `oxo-flow test --deep` 发出（不是 `validate`/`lint`）。检查和理由见[test 命令参考](../commands/test.md#check-categories)；仅 `D001` 为错误，其余警告。

| 码 | 严重度 | 检查 |
|---|---|---|
| [`D001`](../commands/test.md#check-categories) | error | 脚本文件存在（`script =` 首 token、`Rscript scripts/x.R` 等普通解释器调用、显式路径命令） |
| [`D002`](../commands/test.md#check-categories) | warning | 环境定义存在（conda/mamba YAML、venv 目录、`venv_requirements`、`pixi.toml`） |
| [`D003`](../commands/test.md#check-categories) | warning | system 后端二进制在 `PATH` |
| [`D004`](../commands/test.md#check-categories) | warning | 参考数据存在（命令使用的路径型 `[config]` 值、`reference_dir` 派生工具索引、`[[references]]` 输出） |
| [`D005`](../commands/test.md#check-categories) | warning | 生物信息头契约匹配 `[rules.types]` 注解 |
| [`D006`](../commands/test.md#check-categories) | warning | `[[reference_db]]` 声明 `checksum` 与磁盘参考文件匹配 |

### 科学预检建议（`SCI-*`） {#scientific-preflight-advisories-sci-}

`SCI-*` 目录由 `oxo-flow diagnostics list scientific` 枚举。建议子集（`ADVISORY_SCI_CODES`）绝不阻断，绝不送入 AI 纠正循环：运行并发/硬件建议及下述数据检查，读取有界本地证据，缺失/畸形时报告“unknown”（无发现）。

- **`SCI-REF-NAMING`**——同规则使用的参考 FASTA `.fai` 与 BAM `@SQ`/VCF `##contig` 名称在规范染色体拼写上不一致（`chr1` 对 `1`、`chrM` 对 `MT`），逐规范染色体比较（共享拼写对齐该 contig；alt/decoy 名称忽略）。
- **`SCI-BAM-M5`**——BAM 头 `@SQ M5` 校验和与声明参考 FASTA contig MD5 不一致（去除可打印 ASCII `0x21`–`0x7E` 外字节后取大写碱基——SAM/htslib `samtools dict` 约定），不区分大小写比较。仅比较 M5 格式良好且参考 `.fa` + `.fai` 可读的 contig；索引偏移通过廉价归属启发式（非零且前一字节换行——拒绝行中陈旧偏移，但不证明记录起点）；每 contig 扫描上限 256 MiB 字节（碱基加换行）和 800 万行，每次分析 512 MiB、每对 64 contig、每缓冲行 1 MiB——超出均 unknown。
- **`SCI-COUNTS-INT`**——单细胞 `.mtx`/`.mtx.gz` 矩阵声明 real 值，有界样本（1 MiB 内前 512 值）含非整数条目（可能对数归一化矩阵送入计数工具）。`.h5ad`/HDF5 暂缓（无纯 Rust reader）。
- **`SCI-DB-LOAD`**——STAR 基因组索引或 Kraken2 数据库目录磁盘大小超过规则声明内存；工具可能加载或内存映射，因此为建议。

队列规模和重复**不自动化**（`SCI-REPLICATES` 按 issue #1471 范围决策仅文档）：每组单样本常是有意探索/试点设计，重复充分性取决于检测和问题——由作者检查。`SCI-DESEQ2-MIN-REPLICATES` 仅覆盖少于三次重复时离散度估计不可靠的狭窄差异表达配置。

### 基准术语 {#benchmark-terms}

- **pass@1 / pass@k**——单次生成（或 k 次尝试至少一次）通过 judge 的概率。用于 [AI 评估](./ai-eval.md) 和 `eval/frontier/`。
- **fidelity**——确定性检查意图指定的工具确实出现在生成流水线中。仅门禁看不到“错误但有效”的流水线。
- **method guard**——frontier 基准可选每意图 `forbids` 检查（intent v2）：已知对检测错误的声明工具/方法（如 bisulfite 比对用 `bwa`）使单元失败。它是审计识别错误方法的狭窄文本存在守卫，不是科学 judge。
- **judge layers**——frontier 基准累积报告成功：(a) 仅门禁，(b) 门禁 + fidelity，(c) 门禁 + fidelity + method guard。intent v2 以 (c) 为主要结果，任何层都不证明科学或执行正确。
- **seed**——相同设置下同一意图的一次重复；多个 seed 测量采样方差，而非引用一次幸运/不幸运行。

## 另见 {#see-also}

- [工作流格式参考](./workflow-format.md)——完整 TOML 规范
- [DAG 引擎](./dag-engine.md)——依赖解析
- [通配符参考](./wildcards.md)——模式展开细节

---
