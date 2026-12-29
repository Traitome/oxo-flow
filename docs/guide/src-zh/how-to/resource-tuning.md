# 资源调优指南 {#resource-tuning-guide}

!!! info "中文翻译说明"
    本页由 coding agent 直接依据英文原文逐页翻译；命令、代码、路径和诊断标识符保持不变。如语义存在疑问，请以英文原文为准；欢迎提交术语或译文修正。

    [阅读英文原文](https://oxo-flow-docs.invalid/latest/how-to/resource-tuning/)

本指南介绍在 oxo-flow 工作流中声明 CPU、内存、GPU 和磁盘资源的最佳实践。

## 线程声明 {#thread-declaration}

线程数应与工具的实际并行能力匹配。超额分配会浪费内存，分配不足会浪费时间。

| 工具 | 推荐线程数 | 说明 |
|---|---|---|
| **BWA-MEM2** | 12-16 | 可占满约 12-16 个核心；更多线程无益 |
| **STAR** | 16-32 | 在可用核心范围内扩展良好 |
| **samtools sort** | 4-8 + 2G/thread | 受内存限制：每线程 2GB |
| **samtools index** | 2-4 | 并行能力有限 |
| **GATK HaplotypeCaller** | 4-8 | Java 并行能力有限 |
| **GATK MarkDuplicates** | 1-2 | 基本为单线程 |
| **fastp** | 8-16 | 并行化良好 |
| **FastQC** | 2-4 | 并行能力有限 |

```toml
# Example: BWA alignment
[[rules]]
name = "bwa_align"

[rules.resources]
threads = 16
memory = "32G"  # 2× expected input size
```

!!! warning "引擎约定"
    - 始终在 `[rules.resources]` 子表中声明资源。已弃用的规则级 `threads`/`memory` 简写仍然有效，且两者同时存在时**优先于**子表。
    - 在子表中，`threads <= 1` 表示“未设置”——引擎回退到 `[defaults].threads`。若要让规则使用少于默认值的线程，请声明 `threads = 2` 或更高。只能通过已弃用的规则级简写 `threads = 1` 强制恰好一个线程（lint 会以 [W025](../reference/glossary.md#diagnostic-codes) 标记）；`resources.threads = 1` 始终按“未设置”读取。

## 内存声明 {#memory-declaration}

### 经验法则 {#rule-of-thumb}

| 操作类型 | 内存公式 |
|---|---|
| **比对** | 最大输入文件大小的 2-4 倍 |
| **变异检测（WGS）** | 32-64G |
| **变异检测（panel）** | 8-16G |
| **排序/索引** | 线程数 × 2G |
| **组装** | 大基因组需要 100-200G |

### 常用生物信息学工具 {#common-bioinformatics-tools}

| 工具 | 内存建议 |
|---|---|
| **BWA-MEM2** | 人类 WGS 使用 32G |
| **STAR** | 人类基因组使用 64G |
| **GATK HaplotypeCaller** | WGS 使用 32G，panel 使用 8G |
| **GATK BaseRecalibrator** | 16G |
| **samtools sort** | 线程数 × 2G（每线程 2G） |
| **freebayes** | 16G |

```toml
# Example: WGS variant calling
[[rules]]
name = "haplotype_caller"

[rules.resources]
threads = 8
memory = "64G"
```

## GPU 资源 {#gpu-resources}

### SLURM GPU 请求 {#slurm-gpu-request}

```toml
[[rules]]
name = "gpu_training"

[rules.resources]
threads = 8
memory = "64G"

[rules.resources.gpu_spec]
count = 2
model = "A100"
memory_gb = 40
```

生成的 SLURM 指令：`--gres=gpu:A100:2:40g --mem-per-gpu=40G`（模型字符串原样传递）

### 常用 GPU 工具 {#common-gpu-tools}

| 工具 | GPU 内存 | 说明 |
|---|---|---|
| **ParaBricks** | 每个 GPU 40+ GB | 推荐 NVIDIA A100 |
| **Clara Parabricks** | 32+ GB | GPU 加速变异检测 |
| **DeepVariant GPU** | 16+ GB | 比 CPU 版本更快 |

### PBS/SGE GPU {#pbssge-gpu}

GPU 语法因站点而异。请在 `[cluster]` 部分使用 `extra_args`：

```toml
[rules.resources]
gpu = 2

[cluster]
extra_args = ["-l ngpus=2:type=a100"]  # Site-specific
```

## 需求未知时的资源提示 {#resource-hints-for-unknown-requirements}

如果不了解确切需求：

```toml
[[rules]]
name = "novel_tool"
shell = "process_large_data.sh"

[rules.resource_hint]
input_size = "large"     # ~100GB input
memory_scale = 2.5       # Need 2.5× input size = 250GB
runtime = "slow"         # reserved: parsed, but not consumed by the scheduler — `lint` flags it with W037
```

预计内存：100GB × 2.5 = 250GB

`runtime` 提示是保留的调度器参数——与 `io_bound` 一样，它会被解析，但目前不会被调度器使用，`lint` 会以 `W037` 标记每次使用。只有 `input_size` 和 `memory_scale` 会影响规划；若要声明可执行的限制，请改用 `resources.time_limit` / `resources.memory` / `resources.threads`。

## 资源预算 {#resource-budgets}

```toml
[resource_budget]
max_threads = 64        # Cap any rule at 64 threads; also caps the local pool
max_memory = "256G"     # Cap any rule at 256GB; also caps the local pool
max_jobs = 10           # Cap concurrently running jobs (clamp; see below)
```

`max_threads`/`max_memory` 是**两条执行路径上的硬性单规则上限**，预算随工作流一起版本化——在资源分配内部由 `oxo-flow run` 启动的分片与集群提交遵循同一个 `.oxoflow` 文件。

- **本地**（`oxo-flow run`）：如果规则声明的 `threads`/`memory` 超过上限，运行会在**任何规则执行之前**中止，并指出违规规则。该上限同时约束本地线程池上限：最多并发运行 `max_threads` 个线程，最多提交 `max_memory` 内存。预算是上限，绝不是容量声明——为集群节点写入 `max_threads = 64` 不会提升 10 CPU 笔记本的线程池；有效值为 `min(detected, cap)`。较大的 `--max-threads`/`--max-memory` CLI 值会被预算截断（预算是上限）；较严格的 CLI 值优先；未显式指定 CLI 值时继承预算，运行会打印一行提示，说明当前生效的上限。
- **集群**（`oxo-flow run --profile <name>`）：如果规则声明的 `memory`/`threads` 超过上限，运行会在**提交任何任务之前**中止，并列出所有违规规则：

  ```
  Error: [resource_budget] exceeded by 1 rule — nothing was submitted:
    rule 'big_mem' requests 64G but [resource_budget] max_memory = 32G
  ```

- `oxo-flow cluster submit` 生成脚本时不检查预算——只有 `run --profile` 集群路径会在那里执行预算。
- 无法读取的上限或零上限是错误，绝不表示“无上限”：`max_memory =
  "lots"` 和 `max_threads = 0` 会带错误信息中止。`dry-run` 解析相同的上限，在摘要中打印它们，并在 `-j` 建议中使用线程上限。

本地快速失败示例：

```
Error: resource budget too small for 1 rule; no rules were run:
  - rule 'big_mem' requires 1024MB memory but the run's memory cap is 16MB (--max-memory / [resource_budget] max_memory)
```

`max_jobs` 是整个运行的并发上限，且**在两条路径上都会执行**：

- **本地**（`oxo-flow run`）：它会截断请求的 `-j/--jobs` 并发度。在 `max_jobs = 4` 下请求 `-j 16` 最多同时运行 4 个任务，并打印警告说明这一点——不会报错，因为任务数是总量，不是单规则请求。
- **集群**（`oxo-flow run --profile <name>`）：它以相同方式截断解析后的在途提交上限（`--max-submitted` > profile 值 > 驱动默认值），警告风格也相同。

上述单规则条款仅适用于 `max_threads`/`max_memory`：任务数上限是总量，因此不存在“单个规则超过上限”的条件——预算限制的是同时运行的数量。

### 成本预算（`max_cost`） {#cost-budgets-max_cost}

`max_threads`、`max_memory` 和 `max_jobs` 都限制规则的*能力*——线程数、内存量和同时运行的任务数。可选的 `max_cost` 表则限制*支出*：一旦运行累计成本达到声明金额，它就阻止引擎调度**新的**就绪规则。它基于归一化资源账本构建，使用**用户声明的费率**——绝不使用供应商账单，也绝不是价格目录。

```toml
[resource_budget]
max_cost = { amount = 10.0, currency = "USD", cpu_second_rate = 0.0001, gb_second_rate = 0.00002 }
```

- `amount`（数字，必填，> 0）——以 `currency` 计价的上限。
- `currency`（字符串，必填，非空）——标签；仅做**相等性**比较，不做汇率换算。
- `cpu_second_rate`（数字，可选）——每累计 CPU 秒的成本。
- `gb_second_rate`（数字，可选）——每累计 GB 秒的成本（按规则求和 `max_rss_bytes / 1e9 * wall_time_secs`）。
- `on_unknown`（字符串，可选，默认 `"refuse"`）——无法计算累计值时的行为：`"refuse"`（失败关闭）或 `"report"`。

至少必须存在一个严格为正的费率；一个费率为 `0` 时，允许同时存在另一个正费率（该指标贡献 `0`），而缺失费率表示该指标未定价。只有 `0` 费率的预算会被拒绝——它永远累计为常数 `0`，永远不会触发限制。成本按本次调用中实际执行的规则累计：

```text
accrued = cpu_second_rate * sum(rule.cpu_seconds)
        + gb_second_rate   * sum(max_rss_bytes/1e9 * wall_time_secs)
```

**未知绝不是零。** 如果配置的费率依赖某个已执行规则未报告的指标，`accrued` 为 `null`（绝不是 `0`），并列出相关规则名称。受预算约束的运行随后要么拒绝继续（`on_unknown = "refuse"`，默认失败关闭），要么继续运行并报告无法界定的剩余部分（`"report"`）。在 `"report"` 下，累计值未知时上限**不**具有约束力——调度继续，完成时未知剩余部分会呈现到运行摘要（`--json` 的 `cost_budget`，含 `accrued: null`、`unknown_rules`、`on_unknown: "report"`、`pending_ready: []`）、列出问题规则的 `Cost budget:` 控制台行和账本中，而不是强制执行。预算与规则自身报告成本之间的币种不一致**始终**失败关闭。

- **本地**（`oxo-flow run`）：强制执行发生在调度器分发门禁——与磁盘压力保护 withholding 新工作的位置相同。当 `accrued >= limit`（或在 `refuse` 下累计值未知）时，不再分发新的就绪规则。在途规则会运行完成；**不会**被终止或回滚。一旦没有在途任务且无法分发新工作，运行会以可观察的方式中止，结构化运行状态为 `cost_budget_exceeded`，并指出计量方式、累计金额（或“unknown”）、上限及任何未知剩余部分，然后以非零状态退出。锁存的停止状态优先于 DAG 死锁诊断（如同磁盘压力 Hold 挂起），因此当剩余规则因上游失败而阻塞时，受预算约束的运行绝不会被误报为 "Deadlock detected"。如果超限恰好发生在运行最后一次 settle——没有尚未分发的工作——运行按自身计数结束，摘要仍携带 `cost_budget` 详情，因此超限绝不会不可见。
- **集群**（`oxo-flow run --profile <name>`）：相同的累计逻辑会在达到上限时停止新提交。停止结果由驱动自身的成本停止错误标识；在已锁存上限之后出现的 deadline 或 stall 失败保留其真实身份，而仅仅因超过上限结束的运行会报告自身判定，并附带 `cost_budget` 详情。
- 没有 `max_cost` 的工作流与之前的行为逐字节一致。

由于执行前不存在运行指标，规划时的成本**无法估算**：`dry-run`/`validate` 报告声明的预算，但绝不编造估算值。字段表见[工作流格式 → 成本预算](../reference/workflow-format.md#cost-budget-resource_budget-max_cost)，账本的 `budget`/`cost_accrual` 字段见[`report` → 资源账本](../commands/report.md#resource-ledger-resource-ledger)。

## CPU 超额分配警告 {#cpu-oversubscription-warning}

线程自动检测刻意保持宽松：调度池可以使用检测到的每个 CPU。这既是性能优势，也是运维问题——在共享的 64 核节点上，`-j 8` 配合每规则 8 线程会占用全部 64 核长达数小时，使计算包过热，并挤占同租户资源。因此，当计划的最坏情况线程需求达到检测到 CPU 数的 80% 时，引擎会在**执行前**发出警告。

估算按每个调度并行波次进行：`min(-j, wave width) × heaviest rule threads in that wave`，两个因子都受有效线程池上限约束。严格串行的工作流（每波次一个规则）即使使用较大的 `-j`，也绝不会被报告为占满 CPU；而在 64 核机器上运行单个 64 线程规则则会。

```
WARN planned thread demand 64 = up to 8 concurrent jobs × 8 threads/rule,
     vs 64 detected CPUs (100%) — the run will occupy all cores; pass
     --max-threads N or lower -j to leave headroom for the OS and co-tenants
```

检测到的 CPU 数具有 cgroup 感知能力：`num_cpus` 遵循 affinity/cpuset 和 cgroup v1/v2 CPU 配额（`container --cpus`、systemd `CPUQuota=`、`cpu.max`），因此处于 `CPUQuota=200%` 作用域下的 4 核主机会报告为 2 个 CPU。警告基于本地运行将构建的**有效线程池上限**计算（`min(detected, [resource_budget] max_threads)`，或显式 `--max-threads`），因此留有余量的上限会消除警告；达到或超过主机容量的上限仍会报告饱和。估算针对每个调度并行波次，且仅限于运行实际会执行的规则（包括 `-t`/`--module` 过滤）。

`dry-run` 为其建议的 `-j` 使用相同的检测值（以及工作流预算），因此预览可在运行前显示安全的起点。

## HPC 与本地最佳实践 {#hpc-vs-local-best-practices}

| 环境 | 建议 |
|---|---|
| **本地工作站** | 按实际资源声明（为稳定性少分配） |
| **本地服务器** | 声明容量的 80-90% |
| **HPC 集群** | 按调度器分配量声明 |
| **云** | 为成本效益最小化声明 |

### 示例：同一工作流，不同目标 {#example-same-workflow-different-targets}

由于规则名称在一个工作流内必须唯一，请将各目标变体放在**不同文件**中（或赋予不同名称）：

```toml
# workflows/local.oxoflow — local development (undersubscribe)
[[rules]]
name = "align"

[rules.resources]
threads = 4
memory = "8G"
```

```toml
# workflows/hpc.oxoflow — HPC production (full allocation)
[[rules]]
name = "align"

[rules.resources]
threads = 32
memory = "128G"
partition = "highmem"
```

## 磁盘空间 {#disk-space}

为大型中间文件声明磁盘需求：

```toml
[[rules]]
name = "assembly"
shell = "assemble.sh"

[rules.resources]
disk = "500G"  # Warn if <500GB available
```

当磁盘需求超过可用空间时，oxo-flow 会发出警告，但无法强制执行用量限制。

## 故障排查 {#troubleshooting}

### 任务因 OOM 被终止 {#job-killed-by-oom}

- 增加内存声明
- 通过系统监控检查实际内存使用量
- 考虑将输入拆分为更小的块

### 超时终止子进程 {#timeout-killing-child-processes}

在 Unix 系统上，超时会终止规则的整个进程树：先发送 SIGTERM，10 秒宽限期后发送 SIGKILL（最深的后代进程优先）。

解决方案：使用自行管理清理工作的包装脚本：

```bash
#!/bin/bash
cleanup() { kill $(jobs -p) 2>/dev/null; }
trap cleanup EXIT
your_long_running_command &
wait
```

### 超额分配警告 {#oversubscription-warnings}

如果出现警告但工作流成功，可以：

1. 降低声明以匹配系统
2. 保留声明并接受警告
3. 增加系统资源

## 使用 DAG 指标优化 {#optimizing-with-dag-metrics}

在调优资源之前，使用 `oxo-flow graph` 获取结构洞察：

```bash
oxo-flow graph pipeline.oxoflow
```

头部显示关键指标：

```
┌──────────────────────────────────────────────────────────┐
│ Workflow DAG: 12 rules, 15 dependencies                   │
│ Depth: 5, Width: 4, Critical path: 5 steps               │
└──────────────────────────────────────────────────────────┘
```

### 解读指标以规划资源 {#interpreting-metrics-for-resource-planning}

| 指标 | 含义 | 资源影响 |
|---|---|---|
| **深度** | 顺序阶段数 | 决定最短实际耗时；每一级都是同步屏障 |
| **宽度** | 任一级的最大规则数 | 峰值并行度——将 `-j` 至少设为此值 |
| **关键路径** | 最长依赖链 | 瓶颈——优化工作应聚焦于此 |
| **规则数** | 工作流节点总数 | 总体规模；数量较多时可能受益于集群后端 |

### 可执行建议 {#actionable-guidance}

- **宽度 = 1**：DAG 完全串行。在增加线程之前，先考虑能否将大型规则拆分为独立子任务以产生并行性。
- **宽度 > `-j`**：部分并行规则会排队。提高 `-j` 至宽度或更高，以获得最大吞吐量。
- **关键路径 ≈ 深度**：各级深度相同——没有明显瓶颈分支。如果运行时间过长，优化每一级中最慢的规则。
- **关键路径 < 深度**：部分分支较浅。关键路径上的规则是优化重点——为它们分配更多线程/内存。

### 示例：调优菱形工作流 {#example-tuning-a-diamond-workflow}

```bash
oxo-flow graph pipeline.oxoflow
# Depth: 3, Width: 2, Critical path: source → left → merge
```

洞察：

- 最大并行度为 2（宽度）——`-j 2` 已足够
- 关键路径为 `source → left → merge`——`right` 不在其上
- 如果 `left` 耗时 2 小时，无论 `right` 多快，它都是瓶颈
- 先优化 `left`（更多线程、更快的工具），再考虑 `right`

## 另请参阅 {#see-also}

- [工作流格式参考](../reference/workflow-format.md)
- [DAG 引擎](../reference/dag-engine.md)
- [DAG 编辑 API](../reference/dag-edit-api.md)
