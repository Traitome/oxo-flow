# 故障排查指南 {#troubleshooting-guide}

!!! info "中文翻译说明"
    本页由 coding agent 直接依据英文原文逐页翻译；命令、代码、路径和诊断标识符保持不变。如语义存在疑问，请以英文原文为准；欢迎提交术语或译文修正。

    [阅读英文原文](https://oxo-flow-docs.invalid/latest/how-to/troubleshooting/)

使用 oxo-flow 时的常见问题及其解决方案。

## 初学者常见问题 {#beginner-common-issues}

如果工作流未按预期运行，请先检查以下常见事项：

1.  **输入文件存在吗？** 确保起始数据（例如 FASTQ 文件）位于正确目录。
2.  **工具已安装吗？** 如果未使用受管理环境（Conda/Docker），请确保系统已安装 `bwa` 或 `samtools` 等工具。
3.  **先做 dry-run 吗？** 运行 `oxo-flow dry-run workflow.oxoflow`，查看 oxo-flow *打算*执行什么，而不实际运行命令。
4.  **工作目录正确吗？** 确保从项目根目录（包含 `.oxoflow` 文件的目录）运行命令。

### “运行了，但什么也没发生” {#it-ran-but-nothing-happened}

**症状**：`oxo-flow run` 显示成功，但没有出现输出文件。

**解决方案**：

1. 检查 `.oxoflow` 文件中的输出目录路径——路径相对于工作流文件位置
2. 使用 `oxo-flow debug workflow.oxoflow` 查看实际运行的命令
3. 确认 shell 命令确实创建了输出文件：
   ```bash
   # Test the command manually
   mkdir -p data && echo 'Hello from oxo-flow!' > data/greeting.txt
   ls data/greeting.txt  # Does the file exist?
   ```

### “找不到工作流文件” {#no-workflow-file-found}

**症状**：不带参数运行 `oxo-flow run` 会因“no .oxoflow file found”而失败。

**解决方案**：

1. 确保当前目录包含 `.oxoflow` 文件
2. 或显式指定工作流路径：`oxo-flow run path/to/workflow.oxoflow`
3. 如果不存在工作流，使用 `oxo-flow init my-pipeline` 创建新项目

### “validate 报解析错误” {#validate-fails-with-parse-error}

**症状**：`oxo-flow validate workflow.oxoflow` 显示 TOML 语法错误
（例如 `parse error in workflow.oxoflow: ...`）

**常见 TOML 错误**：

| 错误 | 错误写法 | 正确写法 |
|---------|-------|---------|
| 缺少引号 | `name = my-rule` | `name = "my-rule"` |
| 数组语法错误 | `[rules]` | `[[rules]]` |
| 字符串未闭合 | `shell = "echo` | `shell = "echo hello"` |
| 表头无效 | `[[rule]]` | `[[rules]]` |
| 方括号或花括号不匹配 | `input = ["a.fq"` | `input = ["a.fq"]` |

使用 `oxo-flow validate workflow.oxoflow` 获取详细错误信息，并参阅 [TOML 入门](../reference/workflow-format.md#toml-primer) 了解基本语法。

---

## 工作流解析错误 {#workflow-parsing-errors}

### 规则名称重复 {#duplicate-rule-names}

**症状**：`duplicate rule name: 'step1'`

**解决方案**：每个规则必须有唯一的 `name` 字段。如果使用 `[[include]]` 指令，请使用 `namespace` 字段避免冲突：

```toml
[[include]]
path = "shared_rules.oxoflow"
namespace = "shared"
```

## 执行错误 {#execution-errors}

### 规则以非零退出码失败 {#rule-fails-with-non-zero-exit-code}

**症状**：`rule 'bwa_align' failed with exit code 1`

**解决方案**：

1. 运行 `oxo-flow debug workflow.oxoflow -r bwa_align`，查看完成所有变量替换后的展开命令。
2. 检查日志输出中的 stderr 信息。
3. 尝试在终端中手动运行展开后的命令。
4. 确认所需工具已安装，并可在规则的环境中访问。

### 找不到命令 {#command-not-found}

**症状**：`sh: bwa: command not found`

**解决方案**：工具不在系统 PATH 中。可以：

- 在规则中指定环境：
  ```toml
  environment = { conda = "envs/alignment.yaml" }
  ```
- 或确保工具已安装且可访问。

### 超时 {#timeout-exceeded}

**症状**：`command timed out`（退出码 124）

**解决方案**：通过 `--timeout` 参数增加超时时间，或为规则分配更多资源（线程/内存）。

### 稀释深度超过所有样本（QIIME2 core diversity） {#rarefaction-depth-exceeds-all-samples-qiime2-core-diversity}

**症状**：`core-metrics-phylogenetic`（或任何运行 QIIME2 稀释的规则）失败，并显示：

```
The rarefied table contains no samples or features. Verify your table is
valid and that you provided a shallow enough sampling depth.
```

**原因**：特征表中每个样本的合并读数都少于 `sampling_depth`，因此稀释表为空。这常见于按真实队列数据规模设置工作流默认值（例如 1000）来运行试点数据集的情况。

**解决方案**：

1. 检查每个样本的深度（`feature-table summarize` / 工作流的摘要规则），找出实际最大值
2. 降低深度：`oxo-flow run workflow.oxoflow sampling_depth=500`
3. 重新运行——配置跟踪只会重新执行受影响的规则及其依赖者；较早的规则会从检查点跳过

## 通配符问题 {#wildcard-issues}

### 通配符未解析 {#unresolved-wildcards}

**症状**：`wildcard error in rule '...'`（例如无法解析的 `{sample}` 占位符）

**解决方案**：确保提供了通配符值。`{sample}` 等通配符必须从以下来源解析：

- 与现有文件匹配的输入文件模式
- 配置部分中的显式值
- scatter 配置

### 通配符约束冲突 {#wildcard-constraint-violation}

**症状**：`wildcard 'chr' value 'invalid' does not match constraint '^chr[0-9XYM]+$'`

**解决方案**：通配符值不匹配工作流中定义的正则约束。请检查输入文件名是否符合预期命名约定。

## 环境问题 {#environment-issues}

### 设置失败信息包含工具自身输出 {#setup-failure-messages-carry-the-tools-own-output}

**症状**：`environment error (<backend>): setup failed: <cause>`。

该信息嵌入了设置命令捕获的 stdout/stderr 尾部（conda 求解器冲突、Docker 镜像仓库错误、pip 解析器错误），因此根本原因可见于错误信息和检查点的 `stderr_tail` 中，而不只是出现在终端。

### 任何规则运行前中止：环境后端不可用 {#run-aborts-before-any-rule-environment-backend-unavailable}

**症状**：`N environment backends required by pending rules are unavailable; no rules were run:`，随后按每个根本原因列出一条记录，例如：

```
  - conda: conda is not installed or not in PATH — required by 3 pending rules, e.g. `bwa_align` (environment: envs/alignment.yaml); install conda and ensure it is on PATH
```

**原因**：快速失败预检在 DAG 构建后、任何规则执行前运行——待处理规则的每个唯一环境规范都会验证一次，当所需后端二进制缺失时，运行会中止。由于没有规则运行，不会出现某个规则因缺少工具而执行到一半才失败。共享同一损坏规范的规则，以及因相同后端缺失消息而失败的不同规范，会合并为一行，便于运维人员按每条记录修复一个根本原因。

**解决方案**：

1. 安装缺失的后端（或修复其 PATH）——各工具的检查命令见下文对应后端部分
2. 重新运行；预检只会重新验证仍待处理的规范
3. 如果该机器确实没有此后端，将规则环境切换为机器支持的环境

### Conda 环境创建失败 {#conda-environment-creation-fails}

**症状**：`environment error (conda): ...`

**解决方案**：

1. 检查 conda/mamba 是否已安装：`conda --version`
2. 确认环境 YAML 文件存在且有效
3. 检查网络连接（包下载）
4. 尝试手动创建环境：`conda env create -f envs/tool.yaml`

### Conda 环境创建失败并报 Anaconda 服务条款（ToS）错误 {#conda-environment-creation-fails-with-anaconda-terms-of-service-tos-error}

**症状**：首次创建基于 YAML 的 conda 环境的 `run` 在设置阶段失败，conda 拒绝执行并给出服务条款错误（设置输出中同一段内容会出现两次）：

```
CondaToSNonInteractiveError: Terms of Service have not been accepted for the following channels. Please accept or remove them before proceeding:
    - https://repo.anaconda.com/pkgs/main
    - https://repo.anaconda.com/pkgs/r

To accept these channels' Terms of Service, run the following commands:
    conda tos accept --override-channels --channel https://repo.anaconda.com/pkgs/main
    conda tos accept --override-channels --channel https://repo.anaconda.com/pkgs/r
```

oxo-flow 会在错误中追加一行 `Hint:`，给出相同的两条命令和下面的替代方案。请注意，`oxo-flow env check` 在此前会把该规则报告为就绪：该检查是静态的，环境创建——包括 ToS 接受、求解器解析和下载——只在运行期验证。

**原因**：较新的 Anaconda `conda` 版本（已测试 26.1+）在你接受其服务条款之前，拒绝使用默认通道（`https://repo.anaconda.com/pkgs/main` 和 `https://repo.anaconda.com/pkgs/r`）。`conda env create -f <yaml>` 总是会查询这些默认通道，且没有 `--override-channels` 选项，因此即使 YAML 只列出 `conda-forge`（或 `nodefaults`，或 `CONDARC`/`CONDA_CHANNELS` 固定到 `conda-forge`），也会触发该门禁。oxo-flow 的内联包形式（`conda = "bioconda::fastp=1.3.6"`）会传递 `--override-channels`，不受影响。

**解决方案**（任选其一）：

1. 在这台机器上接受一次服务条款，然后重新运行：

    ```bash
    conda tos accept --override-channels --channel https://repo.anaconda.com/pkgs/main
    conda tos accept --override-channels --channel https://repo.anaconda.com/pkgs/r
    ```

2. 安装 [Miniforge3](https://github.com/conda-forge/miniforge#miniforge3)，
   它的 conda 默认使用 `conda-forge`，无需接受 Anaconda 的 ToS；并确保其 `conda`/`mamba` 位于 `PATH` 最前。这也是[第一个工作流教程](../tutorials/first-workflow.md#prerequisites)推荐的环境管理方案。

### 找不到 Docker 镜像 {#docker-image-not-found}

**症状**：`environment error (docker): ...`

**解决方案**：

1. 检查 Docker 是否已安装并运行：`docker info`
2. 验证镜像引用：`docker pull quay.io/biocontainers/bwa:0.7.19--h577a1d6_1`
3. 使用私有镜像仓库时检查身份验证

### HPC 模块不可用 {#hpc-modules-not-available}

**症状**：在环境规范中使用 `modules` 时出现模块加载错误

**解决方案**：确认 HPC 节点上模块系统可用，且指定的模块名称和版本正确：

```bash
module avail gcc
module avail cuda
```

## DAG 问题 {#dag-issues}

### 检测到循环 {#cycle-detected}

**症状**：`cycle detected in workflow DAG: A → B → C → A`

**解决方案**：规则存在循环依赖。错误信息会显示完整循环路径，并用 `→` 箭头连接环中的每个规则。

1. 使用 `oxo-flow graph workflow.oxoflow` 可视化 DAG
2. 选择环中的一条边，决定如何断开：
   - **基于文件的边**：如果 `A` 生成 `B` 消费的文件，而 `B` 又生成 `A` 消费的文件，请重命名一个输出来打破匹配
   - **显式 `depends_on`**：删除闭合循环的 `depends_on` 条目
3. 如果循环是有意设计（例如迭代优化），将规则拆分为独立的前置/后置步骤
4. 重新验证：`oxo-flow validate workflow.oxoflow`

### 缺少输入 {#missing-input}

**症状**：`missing input for rule 'step2': intermediate.txt`

**解决方案**：确保其他某个规则将 `intermediate.txt` 生成为输出，或该文件在工作流运行前已存在。

### 缺少必需的源输入（运行开始时快速失败） {#missing-required-source-input-fail-fast-at-run-start}

**症状**：`workflow is missing required source input(s) — no rule produces them: rule 'qc': input 'raw/S1.fq' does not exist and no rule produces it`

**原因**：规则输入解析到的必需文件不存在，**且** DAG 中没有任何规则生成它们——通常是原始数据被删除、路径拼写错误，或 `sample_pattern` 不再匹配。运行会在任何规则执行前中止，而不是依靠陈旧检查点输出“成功”。

**解决方案**：

1. 恢复源文件（重新下载、重新复制，或修复工作流配置中的路径）
2. 如果文件布局改变，检查 `sample_pattern`/`samples` 声明
3. 如果输入确实可选，将规则标记为 `optional = true`（当多个备选输入中任一个存在即可时，使用 `optional = "any"`）。在本地运行中，如果必需的非可选下游（直接或间接依赖，即使经过一个 `required = false` 的阻塞中间规则）声明了可选规则的输出，跳过的生产者会使该依赖者保持阻塞，本地运行失败；将最终的尽力而为依赖者标记为 `required = false`，或为可选规则提供后备输入，使其仍能生成输出。`run --profile` 集群驱动不会评估 `optional_inputs_missing`
4. 重新运行 `oxo-flow validate workflow.oxoflow` 确认修复

> **注意**：当 `--workdir` 指向工作流目录之外的位置时，位于**工作流仓库内**的源文件（无生产者的已声明规则输入，以及解释器脚本）会在运行开始时自动以符号链接形式接入工作目录——无需手动复制它们，门禁只会在数据确实不存在时触发。工具从已链接文件路径自动派生的配套索引文件（`ref.fa.fai`/`ref.fa.dict`、bwa 的 `.bwt`/`.amb`/`.ann`/`.pac`/`.sa`、`.tbi`/`.csi`/`.gzi`/`.crai`/`.bai`、`.mmi`）也会一并链接。

### 找不到规则 {#rule-not-found}

**症状**：`rule not found: 'algn'`，并附可用规则名称列表

**解决方案**：传给 `-t` 的目标名称或 `depends_on` 中引用的名称与任何规则都不匹配。oxo-flow 支持**前缀匹配**——尝试更短的前缀：

```bash
# Instead of guessing the exact name
oxo-flow run pipeline.oxoflow -t align  # matches "align_reads", "align_bwa", etc.
```

使用 `oxo-flow graph workflow.oxoflow` 查看所有规则名称。

### 规则未并行运行 {#rules-not-running-in-parallel}

**症状**：尽管指定 `-j 8`，工作流仍逐个执行规则

**原因与解决方案**：

1. **DAG 本质上串行**：运行 `oxo-flow graph workflow.oxoflow`，检查头部的 **Width**。如果宽度为 1，每个规则都依赖前一个规则——不可能并行。考虑将大型规则拆分为独立子任务。
2. **资源约束**：如果规则声明了较高的线程/内存需求（例如在 64 线程机器上每个规则需要 32 线程），资源池可能只允许 1-2 个并发任务。可以降低声明，或提高 `--max-threads`/`--max-memory`。
3. **隐式文件依赖**：检查中间输出文件是否使用唯一名称——如果两个规则写入同一输出路径，其中一个会静默覆盖另一个（引擎不会拒绝运行；`oxo-flow lint` 会以 [W033](../reference/glossary.md#diagnostic-codes) 标记）。

### 孤立规则（从未连接的规则） {#orphan-rules-rules-that-never-connect}

**症状**：工作流中存在一个规则，但与其他规则没有任何连接——既不消费其输出，也不为其生成输入。

**检测**：使用 `oxo-flow graph workflow.oxoflow -f tree`，查找没有上游或下游标记的规则。（`oxo-flow clean --orphans` 针对的是另一类对象——`.oxo-flow/chunks/` 下残留的部分传输块目录，而不是未连接的规则。）

**解决方案**：检查输入/输出路径是否有拼写错误。孤立规则通常是由文件路径拼写错误导致引擎无法将其与其他规则匹配。注意，相同位置的不同名称通配符确实会连接（`bqsr/{experiment}/{experiment}.bam` 与 `bqsr/{sample}/{sample}.bam` 匹配——见[graph → 理解指标](../commands/graph.md#understanding-metrics) 中的 **Edge matching** 说明）；如果通配符规则仍显示为孤立规则，则模板在结构或字面段上确实不同（例如 `bqsr/` 与 `bqsr2/`），修复路径即可解决。

### 输出冲突（静默覆盖） {#output-collisions-silent-overwrite}

**症状**：两个规则声明的输出解析为同一文件——例如都写入 `variants/sample.vcf`（可能通过同一目录上 `{smp}` 和 `{sample}` 等不同名称的通配符）。`validate`、`graph` 和 `run` 都会通过——运行报告成功，但**第二个完成的规则覆盖了第一个规则的输出**，下游规则消费了错误的文件。

**检测**：引擎将多生产者输出视为合法（共享暂存目录、多工具汇入），因此不会拒绝运行。`oxo-flow lint` 会标记每一对冲突：

```console
$ oxo-flow lint pipeline.oxoflow
  warning [W033]: output collision: rules 'caller_a' ('variants/{smp}.vcf') and 'caller_b' ('variants/{sample}.vcf') write the same path
    hint: if both rules must stay, gate one with `when` (the intended-writer idiom) or route one to a distinct output directory
```

**解决方案**：为每个规则指定不同的输出目录——或者，当两个规则是绝不能同时运行的备选写入者时（例如 WGS 与 WES 模式），使用互斥的 `when` 条件进行门控：

```toml
# Before (collision — lint reports W033)
[[rules]]
name = "caller_a"
output = ["variants/{sample}.vcf"]

[[rules]]
name = "caller_b"
output = ["variants/{sample}.vcf"]  # ❌ Same path!

# After (fixed — unique directories)
[[rules]]
name = "caller_a"
output = ["variants/caller_a/{sample}.vcf"]  # ✅ Unique path

[[rules]]
name = "caller_b"
output = ["variants/caller_b/{sample}.vcf"]  # ✅ Unique path
```

绝不能同时运行的备选写入者，在使用互斥 `when` 条件门控时可以安全共享路径（见条件执行画廊中的
`wgs_coverage`/`wes_coverage` 写法：[条件执行
画廊](../gallery/conditional-workflow.md)）；`lint` 能识别常见的互补形式——同一表达式上一个规则门控 `X != ''`，另一个门控 `X == ''`——并将该组合报告为 **info** 而非警告（"output collision (unreachable): ... their `when` gates are complementary on 'X' — collision is not reachable at runtime"），从而保留意图可见性，又不会标记不可能发生的竞争。任何其他门控形式仍会报告警告。

### 检测到死锁 {#deadlock-detected}

**症状**：`Deadlock detected: 3 rules stuck. Stuck rules: align_S001, align_S002, align_S003. Check resource constraints (threads/memory) and dependencies.`

**解决方案**：待处理规则卡住，是因为没有规则能变为就绪——通常是上游规则失败，依赖者无限期等待（资源等待不会死锁：超出容量的请求会被截断，显式预算违规会在任何规则运行前快速失败）。一个例外：`[resource_budget] max_cost` 停止已锁存的运行绝不会进入此诊断——已锁存的预算停止优先，运行会以 `cost_budget_exceeded` 结束。请检查：

1. `oxo-flow status`，查找失败的上游规则（卡住规则的依赖）
2. 可能永远无法满足的依赖声明（`depends_on`）
3. 使用 `--keep-going` 重新运行，一次暴露所有上游失败

### 资源预算超限 {#resource-budget-exceeded}

**症状**：`rule 'bwa_align' requires 64 threads but --max-threads caps the run at 32`

**解决方案**：预检预算检查发现某个规则的需求超过显式限制。可以：

```bash
# Increase the budget
oxo-flow run pipeline.oxoflow --max-threads 64

# Or reduce the rule's requirement in the .oxoflow file
[rules.resources]
threads = 32
```

注意：此检查只在 CLI 显式设置 `--max-threads`/`--max-memory` 时触发。自动检测的系统资源不会触发预算失败（只会产生警告）。

## 检查点与恢复 {#checkpoint-and-resume}

### 恢复失败的工作流 {#resuming-a-failed-workflow}

修复失败原因后，重新运行同一工作流。oxo-flow 会检查检查点并跳过已完成的规则：

```bash
oxo-flow run workflow.oxoflow
```

### 清除检查点状态 {#clearing-checkpoint-state}

要强制完整重新运行，请删除检查点文件：

```bash
rm -rf .oxo-flow/checkpoint.json
oxo-flow run workflow.oxoflow
```

### 输入变化自动重建 {#changed-inputs-rebuild-automatically}

重新运行不会盲目复用已完成规则：检查点记录每个规则的输入解析到的文件集合（路径 + 大小 + mtime，对于不超过 64 MiB 的文件还记录内容哈希）。当 glob 或目录输入增加或丢失文件，或普通输入文件被编辑时——包括保持 mtime 不变的等大小重写——规则及其下游会重新执行，即使其输出仍然存在，控制台会打印 `input changes invalidated N rules`。见[输入变化与清单失效](../commands/run.md#input-changes-and-manifest-invalidation)。

若要在消耗计算资源*之前*查看影响范围，[`dry-run`](../commands/dry-run.md#checkpoint-aware-rerun-preview) 会准确预测哪些规则将重新运行（包括下游级联），以及有多少已完成工作受到保护。

## 性能建议 {#performance-tips}

### 工作流运行缓慢 {#workflow-runs-slowly}

1. **提高并行度**：使用 `-j` 同时运行更多任务：
   ```bash
   oxo-flow run workflow.oxoflow -j 8
   ```

2. **检查资源约束**：使用 `oxo-flow debug` 验证资源需求是否合理。

3. **使用缓存**：带有 `cache_key` 的规则会在键、输入、输出和渲染后的命令哈希与上一次运行完全相同时，从内容缓存复用输出；当依赖行为改变但声明输入未变时，请提升键值。（`pipe =
   true` 为远程输入选择 `staging_mode = "stream_fifo"`——真正的 FIFO 流式传输；`format_hint` 仍为 no-op，`lint` 会以 W038 标记。）

### 大型工作流的内存问题 {#memory-issues-with-large-workflows}

对于样本众多（>1,000）的工作流：

1. 使用 scatter/gather 模式分批处理样本
2. 增加系统内存限制
3. 使用集群后端进行分布式执行

## 获取帮助 {#getting-help}

- 运行 `oxo-flow --help` 查看 CLI 用法
- 运行 `oxo-flow <command> --help` 查看子命令详情
- 运行 `oxo-flow debug workflow.oxoflow` 检查解析后的命令
- 查看 [LIMITATIONS.md](https://github.com/Traitome/oxo-flow/blob/main/LIMITATIONS.md) 了解已知限制
- 针对错误或功能需求[提交 issue](https://github.com/Traitome/oxo-flow/issues)

### 报告真实世界问题 {#reporting-real-world-issues}

我们特别重视来自真实部署的反馈。如果您在实际生物信息学工作流中遇到问题（而非测试示例），请在 issue 标题中使用 `[Real-World Testing]` 前缀：

```
[Real-World Testing] SLURM GPU job scheduling fails on cluster with multiple partitions
[Real-World Testing] Conda environment detection issue with custom channels
```

请提供集群类型、oxo-flow 版本，以及实际发生情况与预期情况的描述。更多关于提供有效反馈的指导，请参阅我们的[贡献指南](../development/contributing.md#we-need-your-real-world-feedback)。
