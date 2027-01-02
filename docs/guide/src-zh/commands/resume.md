# oxo-flow resume {#oxo-flow-resume}

从检查点文件恢复被中断的工作流。

## 用法 {#usage}

```
oxo-flow resume [OPTIONS] <CHECKPOINT>
```

## 说明 {#description}

`resume` 命令加载先前由 `oxo-flow run` 生成的检查点，并从上次中断的位置继续执行。已经成功完成的规则会被跳过；仅重新执行未完成或先前失败的规则。

检查点文件（`.oxo-flow/checkpoint.json`）由 `oxo-flow run` 自动创建，保存每条规则的完成状态和基准数据，以及用于变更检测的配置快照和逐规则指纹。

检查点写入采用批处理（通过单一有序写入器写紧凑 JSON；一条规则的终止记录与下一调度批次的运行中标记一起持久化，issue #1520 OPT-03——见 [run：检查点写入协议](run.md#checkpoint-write-protocol-debounced-saves)）。对恢复而言，这意味着规则完成与持久化该完成的写入之间发生 `kill` 时，会看到陈旧的 `running` 条目：规则重新运行，其已完成的下游随之失效，而且只要检查点尚未证明生产者完成，就绝不会派发下游。对于只包含启动时 `running` 集合（没有 `running`/`pending` 执行记录）的 `SIGKILL` 检查点，也同样如此：加载时会将陈旧标记转换为持久化的中断标记，使规则的部分输出绝不可能通过新鲜度门禁。检查点中唯一的执行状态就是此类陈旧 `running`/中断条目，或由 when 跳过/剪枝留下的持久化 `rerun_required` 否决时，仍会继续恢复；只有在没有规则完成或失败、**且**不存在陈旧 running/中断/需要重跑的工作时，`resume` 才报告 `nothing_to_resume`。对于已从工作流永久移除的规则，其持久化 `rerun_required` 否决会保留（不计为正在运行），因此重新添加该规则后仍会重新执行其部分输出；`resume` 会持续提示，直到它被重新执行、失效或检查点被清理。

检查点还记录原运行执行的**工作目录**，因此即使从其他目录调用，`resume` 也会从同一位置重新运行——已完成规则的输出解析方式保持一致并保持跳过。记录的工作流路径和工作目录以绝对路径存储；旧检查点若未记录工作目录，则回退到工作流文件所在目录。

恢复与 `run` 经过相同的配置变更影响分析：如果自检查点写入以来工作流配置或规则定义发生变化，仅重新执行受影响的规则及其下游，且摘要注明变化的字段——`rule definition changed: <rule> (shell)`、`(environment: images/a.sif → images/b.sif)`（issue #1719）。见 [配置变更与精确失效](run.md#config-changes-and-precise-invalidation)。输入变更也以相同方式检测——将 glob、目录和普通文件输入与记录的清单比较，变更输入会触发受影响规则重新执行（见 [输入变更与清单失效](run.md#input-changes-and-manifest-invalidation)）。跨运行检测不受逐运行内容哈希备忘影响（issue #1520）：恢复会为当前文件集重新计算哈希并与记录值比较，因此输入被重写的规则会重新执行。与早期版本相比，有一项运行中保证较弱——同时保留大小和纳秒 mtime 的重写，不再被规则自身在同一次运行内的运行后复查捕获（文件 ≤ 64 MiB；见 [run](run.md#input-changes-and-manifest-invalidation) 中记录的局限）——而且备忘绝不会跨运行携带哈希，包括跨 `resume` 边界。

`resume` 不传入 CLI 配置覆盖，因此有效配置采用工作流默认值。如果原运行带有覆盖（其记录的配置快照不同），恢复运行会打印 **Config drift** 警告，列出每个变化的键及旧 → 新值——计划期门禁的实例（pair/sample `when`、`{meta.*}` 烘焙）会基于默认值重新判断，可能偏离记录的实例集。需通过 `oxo-flow run`（自动恢复）重新传入原覆盖，才能精确复现记录的实例集。

恢复的**本地**运行遵循 `OXO_FLOW_MAX_GPUS` 的容量级 GPU 池限制；`resume` 没有 `--max-gpus` 标志，因此环境变量是每次调用唯一的控制方式（`--max-gpus 0` 仅存在于 `run`）。集群配置会忽略它并发出警告。见 [本地 GPU 容量](run.md#local-gpu-capacity)。

检查点重入和检查点记录的运行时发现的 `output_pattern` 域会在**每次**恢复时重放——包括路由到集群配置的恢复——并在执行规划之前进行。延迟规则实例重新加入计划（其完成记录在相同输出清单验证下复用）。这是有意为之：集群恢复现在会重建记录的计划，而不是静默跳过重放并导致执行不足。因此，记录的重入若与当前工作流冲突，可能在计划阶段触发重入诊断（`E015` pair 冲突 / `E016` 名称冲突），而以前的集群恢复会忽略它；如果这种偏离是有意为之，请移除冲突规则或启动全新运行。

### 输出验证（默认严格） {#output-verification-strict-by-default}

每条成功规则都会在检查点中记录一份声明输出的**清单**：每个展开的输出路径及其大小，对于不超过 `OXO_FLOW_MANIFEST_HASH_MAX_BYTES`（默认 64 MiB）的普通文件，还记录 `sha256` 内容哈希。两种执行路径（本地执行器和集群结算钩子）都会写入清单，且**不**要求 `--provenance`。

`resume` 在复用已完成规则前验证该清单。只有现有新鲜度门禁通过、**并且**当前展开的每个声明输出都有清单条目、文件存在、大小与记录一致，而且条目带有哈希时重算内容哈希也一致，规则才会被跳过。否则规则会重新执行，并给出包含规则、路径和原因的警告。这堵住了此前的静默接受漏洞：已完成但被截断的产物（被终止任务截断的 BAM、写到一半的 VCF）过去仅因 mtime 看似新于输入就会被复用：

```console
WARN strict output verification failed — re-executing the rule instead of
     trusting size+mtime evidence ... rule=align path=aln/S1.bam
     reason="output 'aln/S1.bam' is 500 bytes but the manifest recorded 1024"
```

检查在两个位置进行，两者都必需：**计划前检查**验证运行最终执行集中所有检查点已完成规则——它在检查点重入和 output_pattern 重放之后运行，因此从检查点重建的实例也会被验证——失败时，在检查点中使该规则**及其已完成下游**一起失效，并强制闭包重新执行（自身输出完好但由受损产物构建的下游绝不能跳过）。该失效还会参与墓碑向上级联，使被强制规则对应的临时/已清理变换生产者重新生成，而不是在输入已删除时被跳过。**执行器新鲜度门禁**重新验证任何仍到达它的规则（崩溃残留但无完成记录的输出、目标子集）。集群恢复的计划前检查为提交计划提供依据，其下游级联会重新提交受影响的已完成规则。

失败规则及其下游会一起重新运行；运行不会在下游仍源于受损产物时以 0 退出。安全默认值带来三个有意为之的结果：

- **旧检查点**（输出清单出现之前写入）其已完成规则没有清单，因此下次 `resume` 时这些规则会重新运行——仅此一次。新的完成会记录清单。
- **超过哈希上限**的输出只记录大小，因此**未经验证**：严格恢复会重新运行它。`--provenance` **不会**放宽此规则——其 `checksums` 映射是独立审计轨迹，清单条目仍无 `sha256`，所以超限输出在上限提高前仍未验证（或由 `--trust-mtime` 接受 mtime 证据）。超过上限的同大小损坏只有在上限提高后才能检测。
- 声明输出为**目录**（或其他非普通文件）时没有内容哈希，视为未验证，因此在严格默认值下此类规则会重新运行。

传入 `--trust-mtime` 可退出严格验证，保留历史上的大小+mtime 判定（仅检查存在性和 mtime）——包括集群重新附着接纳场景，可避免因输出无法验证（超限/目录）而重新提交已成功的调度作业。对于无法接受重新哈希/重新运行的大输出或目录输出工作流，这是逃生口。普通 `oxo-flow run` 保留历史上的大小+mtime 门禁；`run --verify-outputs` 让普通运行（例如重试包装脚本）采用相同严格行为，而 `resume` 默认应用该行为。

**覆盖边界。** `resume` 命令（Web 界面的 `resume-checkpoint`）、Web 重试路径和 `run --verify-outputs` 应用严格验证。Web 重试启动 `run --resume-failed --verify-outputs`（所有重试形式都设置该标志——`--resume-failed`、`--rerun` 和 `--from-rule`），因此完成后输出受损的运行在重试时，会重新执行受影响规则及其已完成下游，而不是静默复用。`OXO_FLOW_MANIFEST_HASH_MAX_BYTES` 会转发到本地 Web 服务器子进程环境允许列表，因此本地 Web 启动的运行、重试及其恢复与直接 CLI 运行使用操作者设置的相同上限。Web 集群运行在远程主机上执行暂存副本，使用远程 CLI 自身的环境，因此在那里也必须设置上限。普通 Web 创建仍执行 `run`，按设计保留历史上的大小+mtime 门禁；`status` 不验证，而 `dry-run --verify-outputs` 为预览执行集以只读方式预览相同严格检查（无等价的 `--trust-mtime`；issue #1646）。超过哈希上限的同大小损坏仍未验证（仅大小），因此严格验证会重新运行；提高上限可验证内容一致性，或用 `--trust-mtime` 接受大小+mtime 判定。

### 孤立的 `sample_pattern` 完成记录 {#orphaned-sample_pattern-completions}

`resume` 根据检查点记录的工作流重新规划，从磁盘重新推导 [`sample_pattern`](../reference/workflow-format.md) 发现域。检查点持久化了完成记录所基于的域，因此原运行后删除的样本文件会使其实例退出恢复计划，而检查点仍声称它已完成。委派运行循环会打印警告，列出每个此类孤立实例及其记录的输出路径（不会自动删除任何内容）——与 `status` 和 `dry-run` 显示的报告相同：

```
Warning: 1 instance completed with sample_pattern 'data/{sample}.txt' whose sample file is no longer discovered — the checkpoint still claims it as complete, but it is not in the current plan; recorded outputs are left on disk (never deleted automatically):
  ⚠ count_auto-discovered_b — sample 'b' is gone from the discovery domain (recorded output: res/b.count)
```

恢复样本文件会重新接纳该实例；若其内容变化，普通输入清单失效会使规则重新执行。持久化域是跨运行并集，因此警告会持续出现在恢复中，直到完成声明得到解决。JSON 字段及完整语义见 [孤立完成记录](status.md#orphaned-completions)。

### 检查点格式版本 {#checkpoint-format-version}

每个检查点都记录 `checkpoint_format_version` 标记。如果记录的版本**新于**运行中的引擎——即检查点由未来 oxo-flow 构建写入，而当前引擎无法证明自己理解其已完成规则集——`resume`（以及 `run` 的自动恢复路径）会**拒绝启动**并说明原因，而不是静默信任无法验证的状态。独立 `resume` 命令在自身加载阶段拒绝，早于打印横幅或任何 `--json` 计数，因此不会基于不可信状态叙述任何输出；`--resume-failed` 和所有其他 Execute 路径也以相同方式拒绝。只读预览（`dry-run`）则改为警告，并按所有规则均未完成来规划，以保持预览可用；`status` 仍显示记录列表，但打印相同的信任警告。**没有**该标记的检查点（标记出现之前写入）视为兼容。跨版本契约见 [docs/superpowers/audits/reentry-2026-11.md](https://github.com/traitome/oxo-flow/blob/main/docs/superpowers/audits/reentry-2026-11.md)（§5.2/§5.3）。

### 集群运行：重新附着或放弃 {#cluster-runs-re-attach-or-abandon}

`run --profile <NAME>` 集群运行会在检查点中记录提交所用的 profile 名称/后端/队列，**以及**每个已接受作业的调度器作业 ID。每个 ID 在其作业结算时移除，因此 `cluster_jobs` 映射恰好保存中断驱动器从未观察到进入终止状态的作业。

`resume` 在清除持久化的运行中集合或重新规划执行**之前**，将这些记录的作业与调度器核对：

- **未记录配置且未提供配置**——失败关闭。不清除、不持久化、不执行任何内容；错误会列出每个记录的作业及两个逃生口。
- **profile 可用**——使用显式 `--profile`，否则使用检查点记录的 profile（其文件仍存在于工作流 `profiles/` 目录下）。通过提交时记录的后端重新附着：
    - 已排队/运行中 → 轮询等待直至作业终止；绝不重新提交；
    - 终止成功且每个声明输出均存在 → 规则标记为完成（仅在无实测基准数据时写入 `recorded_as: "adopted from <backend> job <id>"` 基准）。检查点带有该规则输出清单时，输出还必须通过验证（大小和内容哈希）；清单失败则让规则正常重新运行。仅通过 `output_pattern` 声明输出的规则在接纳时没有固定文件可验证；对调度器确认成功的实例直接接纳，不做逐实例文件检查；
    - 终止成功但声明输出缺失 → 发出警告，规则重新运行；
    - 终止失败或取消 → 记录，并由正常恢复重新运行规则；
    - 调度器不可达，或作业既不在实时队列也不在计费存储中 → 失败关闭，并指明作业。
- **`--abandon-jobs`**——通过拥有这些作业的后端取消记录的活跃作业（`scancel`/`qdel`/`bkill`/…），清除其记录，并重新运行规则。profile 可用时重跑保持集群路由；没有可用 profile 时改为**本地**继续（在 stderr 上宣布）。调度器**拒绝**取消时失败关闭：可能仍在运行的作业绝不会被报告为已放弃。已接受的 `scancel`/`qdel`/… 仅表示调度器确认信号已送达，并不证明进程已经停止——仍存在短暂的终止窗口。如果调度器报告 ID 已不存在（记录已清除），取消无法确认任何结果：先用 `oxo-flow cluster status` 核实，然后在恢复前手动从检查点移除该规则的 `cluster_jobs` 条目（或完成该规则）。

核对始终使用**每个作业自身**记录的后端，绝不使用（可能已被编辑的）profile 当前解析出的后端。未结算作业跨越多个调度器的检查点（一个后端崩溃后又在另一个后端运行）会逐组核对，每组通过拥有它的调度器进行——绝不会将作业 ID 交给不同后端。当某组的后端不同于检查点记录的运行时，错误的恢复命令无法知道该调度器的位置/区域；请手动添加其 `--queue` 值（GCP location / Tencent availability zone）。没有记录集群作业的恢复仍会通过记录的 profile 路由（其文件仍存在时），使剩余规则继续在调度器上运行，而不是静默回退到本地执行器。

此功能出现之前写入的检查点没有作业 ID；其恢复行为不变（规则重新运行），且 `run` 有意从不查询 `cluster_jobs`——集群驱动器崩溃后，请使用 `resume`（而非新的 `run`）重新附着。

如果记录的作业所在规则已被后续调用完成、**且不再标记为运行中**，则视为**已结算**：`resume` 会删除陈旧 ID（并持久化清理），而不是轮询可能早已清除的调度器记录。运行中标记是判别依据：`run --rerun` 重新提交已完成规则并记录其新作业 ID，同时规则有意保持完成，因此“已完成且运行中”这一形态视为**活跃**：恢复会轮询或取消作业，而不是删除它，并且绝不允许下游在输出仍被重写时运行。如果确实被取代的作业实际上仍在运行，后续完成已经与它发生竞争——核对完成集合已不再需要的 ID 无法撤销该竞争，而永远拒绝恢复会更糟。

## 选项 {#options}

| 选项 | 简写 | 说明 |
|---|---|---|
| `-j, --jobs <JOBS>` | — | 并行作业数（默认：1） |
| `--ai-recover` | — | 规则失败时启用 AI 错误恢复 |
| `--ai-max-retries <N>` | — | 调用失败时 AI 恢复的最大尝试次数（默认：1；仅重试失败调用；0-100 整数，超出范围的值在参数解析时被拒绝）。与 [`run`](run.md#options) 的恢复侧契约相同——[`template`](template.md#options) 上生成侧的 `--ai-max-retries`（默认 10）是独立参数 |
| `--workdir <DIR>` | `-d` | 恢复执行的工作目录（默认：检查点记录目录） |
| `--keep-going` | `-k` | 作业失败后继续执行（与 `run` 语义相同） |
| `--timeout <SECS>` | — | 每个作业的超时秒数（0 = 禁用），或 `1h`/`30m` 等时长 |
| `--no-report-snapshot` | — | 跳过恢复运行后的自动报告快照（与 `run` 标志相同） |
| `--profile <NAME>` | — | 通过此 profile 重新附着记录的集群作业（并在该调度器上运行剩余规则）。默认使用检查点记录的 profile；两者皆无时，含未结算集群作业的检查点失败关闭 |
| `--abandon-jobs` | — | 取消检查点记录的调度器作业，而非重新附着并等待，然后重新运行其规则（无可用配置时在本地运行） |
| `--trust-mtime` | — | 对已完成规则接受大小+mtime 新鲜度判定，而非验证其记录的输出清单。见 [输出验证](#output-verification-strict-by-default) |
| `--run-id <ID>` | — | 本次恢复所属运行的 id。检查点已有另一 id 时拒绝启动（见[运行谱系](../reference/run-lineage.md)） |
| `--attempt-id <ID>` | — | 本次启动的 id（默认：新 UUID）。已在该运行中使用过时拒绝启动 |
| `--background` / `--detach` | — | 将恢复运行分离到后台进程，并立即以 0 退出（见 [后台运行（--background）](run.md#background-runs-background)）；`--detach` 是别名 |
| `--json` | — | 向 stdout 输出单个机器可读 JSON 文档（人类日志仍在 stderr）；见 [JSON 输出](#json-output) |

## JSON 输出 {#json-output}

`--json`（全局标志）向 stdout 输出单个 JSON 文档。供人阅读的叙述——横幅、`Resume:` 行、执行进度——保留在 stderr，因此监控器无需清理说明文字即可解析 stdout。契约与 [`status`](status.md) 及其余运行生命周期命令（[`run`](run.md#json-output)）相同。

```json
{
  "command": "resume",
  "workflow": "/abs/path/w.oxoflow",
  "checkpoint": "/abs/path/.oxo-flow/checkpoint.json",
  "status": "completed",
  "completed": 3,
  "failed": 0,
  "remaining": 1,
  "skipped_by_when": 2
}
```

| 字段 | 含义 |
|---|---|
| `command` | 始终为 `"resume"` |
| `workflow` | 检查点记录（并重新核对）的工作流路径 |
| `checkpoint` | 已加载的检查点文件 |
| `status` | `nothing_to_resume`（尚未执行任何内容，且无陈旧 running/中断/需要重跑规则；退出 0，不重新运行）、`completed` 或 `failed` |
| `completed` | 检查点中已完成的规则（“已完成”部分） |
| `failed` | 记录为失败且由本次恢复重试的规则 |
| `remaining` | 本次恢复预期执行的规则（工作流规则数减 `completed`；通配符稍后展开）。严格输出验证下，已完成规则在清单失败或缺失时也可能额外重跑，因此实际执行数可超过此值 |
| `skipped_by_when` | 规则被 `when` 门禁跳过时出现；本次恢复会重新判断 |
| `running` | 检查点记录为仍运行中或中断的规则（先前运行中途死亡）会出现；它们会重新运行。不包括已经通过跳过/剪枝解决的持久化 `rerun_required` 规则（恢复仍会为它们继续，并单独叙述提示） |
| `adopted` | 执行集群核对时出现：多少记录的调度器作业被接纳为完成（先验证其声明输出） |
| `cancelled_jobs` | 执行集群核对时出现：重跑前 `--abandon-jobs` 取消了多少记录的调度器作业 |
| `run_id`、`attempt_id` | 已记录的运行 id 和本次启动 id（见[运行谱系](../reference/run-lineage.md)）。`nothing_to_resume` 时以及无法记录时不存在 |

对于**本地**检查点，非 `--json` 路径保留历史退出码和输出格式；唯一状态为陈旧 `running`/中断条目的检查点会有意改变行为：现在恢复其规则，而不是报告 `nothing_to_resume`，并且会清除已从工作流移除或被 `when` 跳过规则的瞬态标记，而不是留下幽灵运行状态（其不可信输出否决保留在 `rerun_required` 中，因此后续符合条件的运行仍会重新执行它们）。记录调度器作业的集群检查点还会叙述重新附着（每个核对的作业一行），并可能在运行循环开始前等待活跃作业——这些叙述是新增的，失败关闭的核对会以非零退出。检查点格式错误或工作流缺失仍以非零退出；在 `--json` 下，输出共享结构化错误信封（`{"command":"resume","errors":[{"code":...,"message":...}]}`），而不是空 stdout。检查点解析/加载失败（缺失、不可读、格式错误，或把工作流文件当作检查点）报告 `code: "CHECKPOINT"`——对同一路径与 [`status --json`](status.md#-json-error-contract) 相同——而工作流 TOML/配置解析错误仍为 `PARSE`。

## 示例 {#examples}

```bash
# Resume from the default checkpoint
oxo-flow resume .oxo-flow/checkpoint.json

# Resume with 4 parallel jobs
oxo-flow resume .oxo-flow/checkpoint.json -j 4

# Accept size+mtime freshness instead of verifying output manifests
oxo-flow resume .oxo-flow/checkpoint.json --trust-mtime

# Machine-readable resume status
oxo-flow resume .oxo-flow/checkpoint.json --json
```

## 注意事项 {#notes}

- 检查点保存原工作流文件路径的引用。如果工作流被移动或重命名，恢复会以清晰错误失败。
- 检查点读取先检查文件状态并限制大小（`OXO_FLOW_CHECKPOINT_MAX_BYTES`，默认 64 MiB）：存在但不是普通文件的路径（FIFO、socket 或设备）不会被打开，直接拒绝；超限文件会拒绝并注明大小及上限——绝不会为了解析失败而整体缓冲。
- 执行前显示记录的工作目录为 `Workdir:`。`--workdir` 可覆盖它（例如项目目录已移动时）。
- 如果检查点存在，`oxo-flow run` 会自动恢复。独立 `resume` 命令适用于检查检查点状态后显式重新运行。
- 恢复前使用 `oxo-flow status` 检查检查点。
- `when` 门禁记录为 `false` 的规则在恢复横幅中报告为**已跳过**，而非失败；旧检查点中的陈旧失败条目不计入失败总数，而且本次恢复会重新判断门禁。
- 检查点记录为仍**`running`** 或**中断**的规则（进程在执行中途被终止）在恢复时始终重新运行——其部分输出绝不会通过新鲜度门禁，其已完成下游随之失效。对于**集群**检查点，此规则仅适用于重新附着无法核对的调度器作业；确认完成的作业会被接纳（见 [集群运行：重新附着或放弃](#cluster-runs-re-attach-or-abandon)）。
- `--background` / `--detach` 分离恢复运行（见 [run 的后台运行部分](run.md#background-runs-background)）。它不能与全局 `--json` 标志一起使用：前台只启动分离的子进程，因此该组合会被**拒绝**（以非零退出并在 stderr 说明原因），与 `run --background --json` 相同。

## 另见 {#see-also}

- [oxo-flow run](run.md)——执行工作流
- [oxo-flow status](status.md)——检查检查点状态

!!! info "中文翻译说明"
    本页由 coding agent 直接依据英文原文逐页翻译；命令、代码、路径和诊断标识符保持不变。如语义存在疑问，请以英文原文为准；欢迎提交术语或译文修正。

    [阅读英文原文](https://oxo-flow-docs.invalid/latest/commands/resume/)
