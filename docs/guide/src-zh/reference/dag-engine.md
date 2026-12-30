# DAG 引擎 {#dag-engine}

!!! info "中文翻译说明"
    本页由 coding agent 直接依据英文原文逐页翻译；命令、代码、路径和诊断标识符保持不变。如语义存在疑问，请以英文原文为准；欢迎提交术语或译文修正。

    [阅读英文原文](https://oxo-flow-docs.invalid/latest/reference/dag-engine/)

有向无环图（DAG）引擎是 oxo-flow 工作流执行模型的核心，负责依赖解析、验证、拓扑排序和并行执行组识别。

---

## 概述 {#overview}

每个 oxo-flow 工作流在执行前编译为 DAG。每节点代表规则，每边代表依赖（规则 B 依赖规则 A 的输出）。

```mermaid
graph TD
    A[fastqc] --> D[multiqc]
    B[trim_reads] --> C[align]
    C --> D
```

---

## 实现 {#implementation}

DAG 引擎使用 [`petgraph`](https://docs.rs/petgraph/) 库实现于 `crates/oxo-flow-core/src/dag.rs`。

### 关键类型 {#key-type}

```rust
pub struct WorkflowDag {
    graph: DiGraph<DagNode, ()>,
    name_to_node: HashMap<String, NodeIndex>,
    output_to_node: HashMap<String, Vec<NodeIndex>>,
    exact_output_to_node: HashMap<String, Vec<NodeIndex>>,
    protected_output_claims: HashMap<NodeIndex, HashSet<String>>,
    input_producers: HashMap<String, HashMap<String, HashSet<String>>>,
    hard_inputs: HashMap<String, HashSet<String>>,
}

pub struct DagNode {
    pub name: String,
    pub rule_index: usize,
    pub optional: OptionalMode,
}
```

- `graph`——节点为 `DagNode`（规则名、规则列表中的索引以及规则的 `optional` 模式）、边为依赖的有向图
- `name_to_node`——规则名到图节点索引映射，O(1) 查找
- `output_to_node`——输出文件模式到生成该输出的**所有**节点映射（因多规则可声明同一输出模式，故用 `Vec`）；它还承载用于依赖推断的 `output_pattern` 声明
- `exact_output_to_node`——已声明的 `output` 字符串仅到其生产者映射，使目标解析绝不把原始 `output_pattern` 模板误判为具体产物
- `protected_output_claims`——逐规则的 `protected_output` 声明；受保护声明也会注册到 `output_to_node`，但只有它们在匹配具体输入时才可作为 shell glob 模式
- `input_producers`——使用方规则名到其展开输入及满足各输入的生产者映射，支持按输出 OR 的死节点传播
- `hard_inputs`——使用方在其硬性 `input` 列表中声明的展开路径；`expand_inputs` 汇集组记录在 `input_producers` 中，但绝不参与死节点传播的门控

---

## 构建 DAG {#building-the-dag}

### `WorkflowDag::from_config()` / `from_rules()` {#workflowdagfrom_config-from_rules}

`WorkflowDag::from_config(&config)` 是常规构造函数 —— `run`、`dry-run`、`graph` 以及 Web 入口都用它构建 DAG。给定已展开的 `WorkflowConfig`，DAG 构建步骤如下：

1. **添加节点**——每规则一个，以 `rule.name` 为键
2. **推断边**——对每规则 B，若 B 任一输入出现在规则 A 输出中，添加 A → B。匹配前，输入/输出路径中的 `{config.x}` 占位符按工作流配置展开，每条规则的 `protected_output` 声明也按其扇出绑定具体化，因此使用受保护输出的使用方会得到真实的边。边来自精确路径匹配、声明的目录输入、glob 输入、具体输入与生产者输出模板的尽力正则匹配、`expand_inputs` 模式以及显式 `depends_on`。
3. **环检测**——验证图无环
4. **验证**——拒绝重复规则名；无生产者的输入视为源文件

```rust
let dag = WorkflowDag::from_config(&config)?;
```

`from_rules(&rules)` 保留旧版无配置匹配（不展开 `{config.x}`，也不处理受保护输出声明），供测试以及 CWL/DSL 导出器使用；`from_rules_with_config(&rules, &values)` 只展开 `{config.x}`。

推断严格为尽力字符串匹配：无法匹配的未解析通配符/glob 保持旧行为（无边、绝不错误）——数据流无法用路径匹配表达时使用显式 `depends_on`。

DAG 含环时返回 `OxoFlowError::CycleDetected`，附环路径（如 `A → B → A`）。

---

## 拓扑排序 {#topological-sorting}

### `execution_order()` {#execution_order}

以有效执行顺序返回规则——每规则位于所有依赖之后：

```rust
let order: Vec<String> = dag.execution_order()?;
// ["fastqc", "trim_reads", "align", "multiqc"]
```

实现使用 petgraph `toposort`（基于 DFS 的拓扑排序），同时作为第二次环检测——环以 petgraph `Cycle` 错误报告并呈现为 `OxoFlowError::CycleDetected`。

---

## 目标感知执行 {#target-aware-execution}

### `execution_order_for_targets()` {#execution_order_for_targets}

oxo-flow 支持仅运行工作流子集——类似 `make <target>` 或 `just <recipe>`。向 `oxo-flow run` 或 `oxo-flow dry-run` 传入 `-t <target>` 时，DAG 引擎计算生成这些目标所需的**最小规则集**。

```rust
let order: Vec<String> = dag.execution_order_for_targets(&["align", "sort_bam"])?;
// Returns align, sort_bam, and all upstream rules they transitively depend on
```

返回列表包含指定目标**及其传递依赖的每个上游规则**，顺序有效；排除下游规则（依赖目标的规则）。

#### 前缀匹配 {#prefix-matching}

为方便支持目标名前缀匹配：

```bash
# Matches all rules whose names start with "qc_"
oxo-flow run pipeline.oxoflow -t qc_

# Disambiguates: "qc_fastqc", "qc_fastp", "qc_multiqc" all match
```

目标名未精确匹配规则时，引擎先检查其是否为声明的输出产物。恰好一个生产者时将目标解析到该规则；多个生产者为 `AmbiguousTarget` 错误（任意执行首个生产者会静默运行错误子集）。无输出匹配时，检查是否有规则名以目标开头；多个匹配则全部纳入。无规则匹配时返回 `RuleNotFound`，附可用规则名。

#### 用例 {#use-cases}

| 场景 | 命令 | 效果 |
|---|---|---|
| 仅运行 QC 步骤 | `-t multiqc` | 执行 fastqc → trim → align → multiqc |
| 运行至比对 | `-t align` | 比对后停止，跳过变异检测 |
| 重跑特定分支 | `-t left -t right` | 运行 source → left、source → right，跳过 merge |
| 从检查点恢复 | `-t final_output` | 仅运行生成 `final_output` 所需部分 |

#### 工作原理 {#how-it-works}

1. **验证**所有目标名（精确规则 → 唯一声明输出 → 前缀回退）
2. 从每目标反向 BFS/DFS，**收集**传递上游依赖
3. **过滤**完整拓扑顺序，仅保留收集节点
4. 返回过滤顺序——目标及依赖按正确执行序列排列

---

## 并行组 {#parallel-groups}

### `parallel_groups()` {#parallel_groups}

按执行级别分组返回规则——同组规则互不依赖，可并发：

```rust
let groups: Vec<Vec<String>> = dag.parallel_groups()?;
// [["fastqc", "trim_reads"], ["align"], ["multiqc"]]
```

`oxo-flow dry-run` 用它按级别展示执行计划，`oxo-flow run` 用它建议 `-j`：每组按自身最重规则评估（`min(group width, cores ÷ heaviest threads in the group)`），建议取各组最大值——因此轻规则宽波次不会被无关重波次饿死。执行时资源池仍强制声明线程，因此使用高于建议的 `-j` 也安全。

---

## 关键路径分析 {#critical-path-analysis}

### `critical_path()` {#critical_path}

**关键路径**是穿过 DAG 的最长顺序依赖链。实现将每边权重设为一步，因此这是结构依赖深度指标，不是墙钟估算。

```rust
let path: Vec<String> = dag.critical_path()?;
// e.g., ["fastqc", "trim_reads", "align", "call_variants"]
```

#### 为何重要 {#why-it-matters}

| 概念 | 含义 |
|---|---|
| **关键路径长度** | 最小顺序规则步数——无法并行消除 |
| **非关键规则** | 依赖深度较短，但单条昂贵时仍可能主导墙钟时间 |
| **瓶颈识别** | 关键路径规则是结构优先级候选；实际时长须另行测量 |

#### 关键路径优先调度 {#critical-path-prioritized-scheduling}

这条按步计路径上的规则是结构优先级候选：为已知成本瓶颈设置高 `priority`，运行循环会先于其他就绪规则调度。指标本身无时长或资源权重，因此不预测总执行时间。

#### 示例 {#example}

菱形 DAG（`source → left, source → right → merge`）中：

- 关键路径：`source → left → merge`（3 步）
- `right` 不在最长步数链上，但墙钟时间仍可能最慢
- `graph` 命令将关键路径长度输出为步数：

```
Depth: 3, Width: 2, Critical path: 3 steps
```

#### 解释输出 {#interpreting-the-output}

- **短关键路径**（浅 DAG）：良好——并行机会更多
- **长关键路径**（深 DAG）：优化关键规则——更快工具、更多线程、更大实例
- **关键路径 ≈ 总规则数**：工作流基本顺序——寻找拆分规则或并行化机会

---

## DOT 导出 {#dot-export}

### `to_dot()` {#to_dot}

生成 DAG 的 Graphviz DOT 表示：

```rust
let dot: String = dag.to_dot();
```

输出：

```dot
digraph {
    0 [ label = "fastqc"]
    1 [ label = "trim_reads"]
    2 [ label = "align"]
    3 [ label = "multiqc"]
    1 -> 2 [ ]
    0 -> 3 [ ]
    2 -> 3 [ ]
}
```

---

## 图指标 {#graph-metrics}

| 方法 | 返回 | 说明 |
|---|---|---|
| `node_count()` | `usize` | DAG 规则数 |
| `edge_count()` | `usize` | 依赖边数 |
| `execution_order()` | `Vec<String>` | 拓扑排序规则名 |
| `parallel_groups()` | `Vec<Vec<String>>` | 按执行级别分组规则 |
| `to_dot()` | `String` | Graphviz DOT 输出 |
| `root_rules()` | `Vec<String>` | 入口规则（无上游依赖） |
| `leaf_rules()` | `Vec<String>` | 终端规则（无下游依赖者） |
| `dependencies(name)` | `Vec<String>` | 规则直接上游依赖 |
| `dependents(name)` | `Vec<String>` | 规则直接下游依赖者 |
| `critical_path()` | `Vec<String>` | 最长顺序依赖链 |
| `metrics()` | `DagMetrics` | 结构指标（深度、宽度、关键路径长度） |

---

## 优先级调度 {#priority-scheduling}

规则可声明 `priority` 字段（整数，默认 `0`）。多规则就绪时，调度器按优先级降序排列，再按名称决胜以保证确定性：

```toml
[[rules]]
name = "critical_qc"
priority = 10   # Runs before other ready rules
```

**重要：** 优先级仅影响*同时就绪规则*之间的顺序。低优先级规则依赖全部满足时，仍会先于等待依赖的高优先级规则运行。优先级不覆盖拓扑约束。

---

## 死锁检测 {#deadlock-detection}

调度器包含自动死锁检测。存在 pending 规则但无一可运行时发生死锁——通常因上游失败且依赖者永远 pending，或存在无法解析的依赖环。

注意：资源等待不会死锁。超出机器检测容量的请求会被钳制（超容量规则预留整个池并独占运行——见 `run.md`），显式 `--max-threads`/`--max-memory` 预算违反在预检中快速失败，早于任何规则运行。

### `check_deadlock()` {#check_deadlock}

每个调度周期后引擎检查：

1. 是否存在 pending 规则？
2. 是否有规则正在运行？
3. 若无运行规则但仍有 pending（永远无法就绪——如依赖失败）→ **死锁**

```rust
state.check_deadlock(&dag)?;
```

### 死锁场景 {#deadlock-scenarios}

| 场景 | 错误 | 解决 |
|---|---|---|
| 循环依赖 | `CycleDetected`——显示环路径（DAG 构建时捕获，早于调度） | 用 `oxo-flow graph` 找到并打破环 |
| 规则卡死但原因不明 | `Config` 错误——“N rules stuck”及卡死规则名 | 检查依赖声明和上游失败（`oxo-flow status`） |

---

## DAG 分析工具 {#dag-analysis-utilities}

### 根与叶规则 {#root-leaf-rules}

```rust
let entry_points = dag.root_rules();  // Rules with no upstream deps — start here first
let final_outputs = dag.leaf_rules(); // Rules with no downstream deps — your end products
```

根规则是入口（通常消费原始数据），叶规则生成最终交付物。

### 孤立规则 {#orphan-rules}

`WorkflowDag` API 无孤立查询，也无专门孤立 lint。最接近的是 `oxo-flow validate` 的 [W020](./glossary.md#diagnostic-codes) 警告：磁盘上不存在且无规则生产的具体输入（“input file 'X' does not exist”，绝对路径为 E010）。磁盘存在但不匹配任何规则输出的输入不做 lint。

### 输出冲突检测 {#output-collision-detection}

输出冲突由 `oxo-flow lint` 强制执行（警告 **[W033](./glossary.md#diagnostic-codes)**）：两规则写同一输出路径——同一模板不同通配符名（`variants/{smp}.vcf` 与 `variants/{sample}.vcf`）及相同字面路径均计入——会触发警告，因为后完成者静默覆盖先完成者。

```
W033: output collision: rules 'caller_a' ('variants/{smp}.vcf') and 'caller_b' ('variants/{sample}.vcf') write the same path
```

为每规则设置不同输出路径解决（如 `caller_a/{sample}.vcf`、`caller_b/{sample}.vcf`）。参见[故障排除 → 输出冲突（静默覆盖）](../how-to/troubleshooting.md#output-collisions-silent-overwrite)。

---

## 内容感知截断 {#content-aware-cutoff}

默认情况下，规则重新运行会带动其全部下游，即使新输出与旧输出完全相同。设置

```toml
[engine]
content_aware_cutoff = true
```

后，每条下游规则在轮到它时、即上游规则完成之后才作判断。仅当以下各项**全部**得到证明时，才作为最新跳过（`inputs unchanged, outputs up-to-date`）：

- 它仅因上游规则重新运行才要运行——而不是因为自身的定义、脚本、环境、配置值、`when` 结果或外部输入发生变化，也不是因为 `--from-rule`；
- 每个输入文件都有记录的内容哈希，当前哈希相同，且输入仍解析为同一文件集；
- 每个记录的输出都存在，并与记录的哈希一致。

该跳过的计数和记录与其他“已是最新”的跳过相同：不运行钩子，并保留真实执行的基准数据。被跳过的规则对其自身的下游视为未变化，因此整条链都可以被截断。一旦某个输出不同，其下游就会运行。

无法证明的情况一律运行，与未设置该键时相同：

- 超过 64 MiB 哈希上限的输入、超过 `OXO_FLOW_MANIFEST_HASH_MAX_BYTES` 的输出、远程对象、`ancient()` 输入，以及清单出现之前记录的完成；
- 运行开始时尚未完成的规则，例如中止运行之后；
- 上次执行被中断的规则，以及随之被迫重执行的已完成下游；`--verify-outputs` 失败时同样如此，其已完成下游也不例外；
- 没有输入或输出的规则，以及上游规则重新运行但不为其提供任何输入的规则（仅 `depends_on`）；
- `temporary` 规则、`checkpoint = true` 规则、`output_pattern` 生产者及由其文件创建的规则、清理分块的使用方，以及插入引擎填充的样本或配对列表的规则。

`--rerun` 绕过截断。提交到集群的运行在任何规则运行之前就选定作业，因此该键在那里不起作用。

---

## 错误条件 {#error-conditions}

| 错误 | 原因 | 解决 |
|---|---|---|
| `Cycle detected: A → B → A` | 两规则或更多形成循环依赖 | 用 `oxo-flow graph` 可视化；移除输入/输出连接或用 `depends_on` 表达预期顺序以破环 |
| `Duplicate rule name` | 两规则 `name` 相同 | 重命名一条；用 `namespace` 和 `[[include]]` 避免冲突 |
| `Rule not found: 'name'` | `-t` 目标引用不存在规则 | 检查拼写；试前缀匹配（`-t al` 可匹配 `align`）；用 `oxo-flow graph` 列出全部规则名（未知 `depends_on` 引用由 `oxo-flow validate` 捕获） |
| `resource budget too small for N rules` | 规则请求超过显式 `--max-threads`/`--max-memory` 预算 | 提高预算、降低规则声明或去掉标志（自动检测容量为软限制——超容量规则钳制并独占运行） |
| `resource exhausted: rule 'x' requires N of resource group 'g' (declared capacity: M)` | 规则组需求超过声明 `[resource_groups]` 容量 | 提高声明容量或降低规则组需求 |
| `resource busy: rule 'x' requires N of resource group 'g' which is at capacity right now (K free)` | 组暂时满载且 `[resource_groups.g] wait = "fail"` 禁止等待 | 组释放后重试、提高 `max`，或设 `wait = "queue"` 等槽位而非失败 |

---

## 常见 DAG 问题排除 {#troubleshooting-common-dag-issues}

### “规则没有并行运行” {#my-rules-arent-running-in-parallel}

1. 检查 `oxo-flow graph` 头部 **Width**。宽度=1 则 DAG 纯顺序（无并行可能）。
2. 确认 `-j` > 1。
3. 检查同深度级规则间无隐式文件依赖。
4. 资源约束可能串行化执行——检查 `--max-threads`/`--max-memory` 是否过严。

### “规则打印 Running 却从不派生进程” {#rules-print-running-but-never-spawn-a-process}

等待资源池的规则外部不可见——运行日志显示 `Running:`，但无子进程、无判决。最常见原因是**共享资源组饥饿**：两组规则声明同一 `[resource_groups]` 条目，而优先级或依赖模式让高优先级侧反复占用槽位（如优先级 20 的 merge 因缺输入失败，生成输入的优先级 10 dump 却饥饿）。

三项引擎机制共同应对——使优先级饥饿**不可能**，而非仅不易发生：

1. **公平派发（积压）。** 运行循环将每轮提交限制在空闲 `-j` 槽位，并对跳过的就绪规则应用**优先级老化**：每轮因上限未提交的就绪规则有效优先级 +1（`effective = declared + rounds waited`）。因此积压中饥饿生产者在等于优先级差距的轮数后超过新高优先级规则。老化仅作用于派发积压——已交给执行器的规则不在就绪列表且永不老化；其等待发生在资源池内，由 FIFO 获取（next）解决。
2. **FIFO 资源获取（保证）。** 资源池严格按到达顺序授予容量：最老等待者优先，其余排队。保证为归纳式——等待者存在时空闲容量只增不减（持有者总会释放），因此队首最终适配，队列排空。后到者绝不能越过资深等待者，等待规则不持有任何资源（预留为原子），因此等待环无法形成：**就绪规则总有界运行，无论优先级模式如何。**
3. **等待可见。** 等待 60 秒后，运行日志为每等待规则输出：

```
waiting for resources: group 'limit_merge': need 1, have 0 held by [merge_R1_data, merge_R2_data]; top thread holders: [...]
```

仍等待的工作流：移除共享组声明（每组规则独立组），补回缺失 `depends_on` 边使下游不能在生产者前启动，或为执行命令却不声明输出的生产者声明 `output`（`lint` 以 [W019](./glossary.md#diagnostic-codes) 警告）。

### “预期运行的规则被跳过” {#a-rule-i-expect-to-run-is-being-skipped}

1. 检查 `depends_on`——是否有未解析显式依赖？
2. 检查 `when` 条件——是否求值为 `false`？
3. 用 `oxo-flow dry-run -t <rule_name>` 查看规则是否在执行计划中——有检查点时逐规则标记显示运行或跳过的确切原因（`[run: input changed]`、`[rerun: downstream of X]`、`[skip: up to date]`）；参见[检查点感知重跑预览](../commands/dry-run.md#checkpoint-aware-rerun-preview)。
4. 检查是否孤立规则（输入不匹配其他规则输出）。
5. 检查检查点——记录输入文件集未变时 `completed` 规则跳过；输入变化自动失效。用 `--rerun` 或删除 `.oxo-flow/checkpoint.json` 强制执行（见[输入变化与清单失效](../commands/run.md#input-changes-and-manifest-invalidation)）。

**持久性与复用保证**：

- 检查点**原子写入**——序列化到同级 `.tmp`、fsync、重命名覆盖目标，再 fsync 父目录。崩溃或断电只留下旧状态或完整新状态，绝无截断文件。
- 使用 `--provenance` 时记录输出校验和参与新鲜度门禁：规则每个输出均有记录摘要时，复用按**内容身份**决定，而非 mtime——`touch` 或时钟偏差不能伪造新鲜度，内容分歧会重执行（超过哈希上限的输出保持 mtime 比较）。
- 独立于 `--provenance`，每个成功规则记录声明输出清单（大小 + 受限 `sha256`）。`resume` 默认验证：已完成规则输出缺失、大小改变或内容变化会重执行，而非报告最新。超过 `OXO_FLOW_MANIFEST_HASH_MAX_BYTES`（默认 64 MiB）和非普通输出在此默认下未验证——提高上限或传 `resume --trust-mtime`。
- 规则超时和中止先以 **SIGTERM 宽限期**（10 秒）终止规则子树，再升级 SIGKILL，使行为良好工具有机会刷盘；宽限期内派生的后代由 KILL 前再次扫描捕获。
- 中止降级**有两层证据**：只有规则 pid 在中止杀死快照中**且**记录为纯信号死亡时，失败规则才降级为*取消*。内核 OOM 同时杀死的兄弟进程信号相同但无快照成员资格——其真实失败记录保留。SIGINT 拆除将引擎杀死规则记录为 `signal = SIGTERM, exit_code = none`（真实证据），而非编造退出码。
- 中止也杀死辅助子进程：每个规则侧生成（环境设置/验证、`pre_exec`、成功/失败钩子）均设 `kill_on_drop`，取消任务会杀死在途子进程而非遗留——中断的 `conda env create` 不再超过环境创建锁并破坏重启创建。中止杀死扫描本身在阻塞池运行（SIGTERM 宽限轮询睡眠最多 10 秒），并在 `abort_all()` 后取**第二次** pid 快照以捕获首次扫描期间生成尝试。
- 临时输出**跨文件系统也原子移回**工作目录：复制到同级临时文件、fsync、重命名就位、fsync 父目录——崩溃只留无文件或完整输出，绝无截断。
- 输入清单在**每规则完成后重新验证**：外部写入者运行中改变输入时，运行大声警告，下次运行重执行规则，而非信任由混合文件状态构建的输出。
- 上传远程输出在记录完成前**对照本地文件验证**（大小始终；存储暴露可比摘要时验 md5——S3 单段上传 ETag、GCS `md5Hash` 或 Azure `Content-MD5`）。
- 带 `cache_key` 规则参与**内容寻址复用**：键 + 输入 + 命令身份匹配先前运行的缓存条目会恢复，而非执行 shell（参与限制见[工作流格式](workflow-format.md)）。
- 声明敏感值在捕获输出中以**明文和编码形式**脱敏（base64、百分号编码、JSON 字符串转义）。
- 失败规则旁路文件（`.oxo-failed`）7 天后自动老化；环境缓存清理为递归。

### “为什么工作流依赖这么多？” {#why-does-my-workflow-have-so-many-dependencies}

- 每个文件输入→输出匹配生成一条边。合并三并行分支输出的规则有三入边。
- 显式 `depends_on` 条目也生成边。
- `oxo-flow graph` 头部依赖数统计所有边——复杂工作流数值高属正常。

### “环错误路径令人困惑” {#my-cycle-error-shows-a-confusing-path}

环路径 `A → B → C → A` 显示循环链。破环步骤：

1. 选环中一条边（如 `C → A`）。
2. 文件边：重命名文件使其不匹配。
3. `depends_on`：移除显式依赖。
4. 用 `oxo-flow validate` 重新验证。

---

## 设计说明 {#design-notes}

- DAG 构建后不可变——修改须从规则重建。
- DAG 构建时通配符模式按模板匹配（尽力而为；`from_config` 推断的两个分支）：不含 `{` 的具体使用方输入按正则与生产者输出模板匹配（`{...}` 编译为 `\S+`，因此 `variants/{sample}.g.vcf.gz` 覆盖 `variants/cohort.g.vcf.gz`）；仍含通配符的使用方输入则按规范模板与生产者输出统一（`canonical_template`，每个 `{...}` → `{}`，issue #863）——因此通配符位置相同的两条规则即使通配符名称不同也会互相连接（`trimmed/{experiment}_R1.fq.gz` ↔ `trimmed/{control}_R1.fq.gz`）。完整展开发生在执行时，`oxo-flow graph --expanded` 展示展开后的运行时 DAG。
- petgraph `DiGraph` 提供 O(V + E) 拓扑排序的高效遍历。
- 环检测使用 petgraph 基于 DFS 的 `toposort`；DFS 遍历也用于重建错误消息中的环路径。

---

## 另请参见 {#see-also}

- [系统架构](./architecture.md)——DAG 引擎如何融入系统
- [`graph` 命令](../commands/graph.md)——DAG 可视化 CLI
- [工作流格式](./workflow-format.md)——规则如何定义 DAG 结构
- [DAG 编辑 API](./dag-edit-api.md)——编程式 DAG 操作（Web UI 编辑器）
- [故障排除](../how-to/troubleshooting.md)——常见 DAG 问题与解决
- [资源调优](../how-to/resource-tuning.md)——用 DAG 指标优化性能
