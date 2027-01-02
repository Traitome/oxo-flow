# `oxo-flow run` {#oxo-flow-run}

执行工作流。

---

## 用法 {#usage}

```
oxo-flow run [OPTIONS] [WORKFLOW] [KEY=VALUE]...
```

---

## 参数 {#arguments}

| 参数 | 说明 |
|---|---|
| `[WORKFLOW]` | `.oxoflow` 工作流文件路径。**可选**——未指定时自动发现：(1) 当前目录 `main.oxoflow`，(2) 当前目录字母序第一个 `*.oxoflow` 文件。 |
| `[KEY=VALUE]...` | 直接配置覆盖（见[配置覆盖](#config-overrides)） |

### 配置覆盖 {#config-overrides}

`KEY=VALUE` 和 `--KEY=VALUE` 适用于任意键；`--KEY VALUE` 空格形式也适用于 `[config]` 中存在的任意键（包括普通 `key = "value"` 条目）——`[config]` 中不存在的键是硬错误（否则未知 flag 无法与选项拼写错误区分；工作流后的 `--key=val` 拼错仍会设置配置变量，因此未声明键优先使用 `=` 形式）。

覆盖键仅连字符与下划线不同的情况会规范化到声明拼写——`--api-token=x` 设置声明键 `api_token`（并继承其 `sensitive` 掩码）；不匹配任何声明键的保留字面拼写。

---

## 选项 {#options}

| 选项 | 简写 | 默认值 | 说明 |
|---|---|---|---|
| `--jobs` | `-j` | `1` | 最大并发作业数。`0` 表示**自动**：由 DAG 并行波次和有效 CPU 上限推导宽度（与 `dry-run` 建议值相同） |
| `--keep-going` | `-k` | — | 作业失败后继续执行 |
| `--json` | — | — | 运行后向 stdout 输出机器可读 JSON 汇总（见 [JSON 输出](#json-output)） |
| `--workdir` | `-d` | 工作流文件目录 | 执行工作目录 |
| `--checkpoint` | — | `<workdir>/.oxo-flow/checkpoint.json` | 本次运行检查点。共享工作目录的工作流变体（`smoke`/`test`/`full`）各用一个路径，以独立恢复（见[变体检查点](#variant-checkpoints-checkpoint)） |
| `--run-id` | — | 已记录的 id 或新 UUID | 本次运行的 id，其所有尝试共用（见[运行谱系](../reference/run-lineage.md)）。检查点已属于另一运行时拒绝启动 |
| `--attempt-id` | — | 新 UUID | 本次启动的 id。已在该运行中使用过时拒绝启动 |
| `--log-file` | — | 工作目录下 `.oxo-flow/logs/oxo-flow.log` | 将运行日志写到自定义路径（相对路径基于工作目录解析；旧日志轮转为 `PATH.1` … `PATH.9`） |
| `--target` | `-t` | 所有规则 | 仅运行指定目标规则或声明输出产物（精确规则名、精确输出或规则名前缀） |
| `--from-rule` | — | — | 从 RULE 下游重跑：使检查点中 RULE 的传递依赖闭包失效，再运行 RULE 及其所有下游。不同于 `--target`（上游闭包），`--from-rule` 向下游传播——在下游新鲜度门禁前失效，使陈旧下游输出随新上游结果重新执行 |
| `--module` | — | — | 运行一个 include 模块及其声明输入的生产者（可重复；与 `--target` 取并集）。模块名为 include 的 `name` 字段或文件 stem（见[部分模块运行](#partial-module-runs-module)） |
| `--retry` | `-r` | `0` | 失败作业重试次数 |
| `--timeout` | — | `0`（禁用） | 每作业超时秒数，或 `1h`/`30m` 等时长 |
| `--max-threads` | — | `0`（自动检测） | 执行可用最大 CPU 线程数。工作流 `[resource_budget] max_threads` 限制有效值（见[资源预算](../how-to/resource-tuning.md#resource-budgets)） |
| `--max-memory` | — | `0`（自动检测） | 执行可用最大内存 MB。Linux 自动检测考虑 cgroup（钳制到最紧 `memory.max`——见[注意事项](#notes)）；工作流 `[resource_budget] max_memory` 也限制有效值。钳制误读有意宽裕切片时显式设置（如 `--max-memory 430000 --retry 2`） |
| `--max-gpus` | — | 缺省（未设置） | **本地**调度器运行规则并发持有最大 GPU 单元数。缺省：适用 `OXO_FLOW_MAX_GPUS`（未设置/`0` = GPU 保持元数据——历史行为，带本地执行器警告）。`0` 即使设置环境也强制关闭。N 启用容量池：规则需求为 `max(resources.gpu, resources.gpu_spec.count)`，预留 `min(demand, N)`，超容量规则预留整个池并独占运行。本地路径上环境值格式错误是硬错误。仅本地——`run --profile` 忽略 flag/env 并警告（不解析环境），集群 GPU 指令不变。启用池时每条运行 GPU 规则通过 `CUDA_VISIBLE_DEVICES`/`HIP_VISIBLE_DEVICES` 固定到不同逻辑设备索引（规则显式 `envvars` 优先）；适用于主机进程后端和 Singularity/Apptainer，Docker 不转发这些变量而依赖自身 `environment.gpus`。这是设备固定，不是内存/计算隔离（见[本地 GPU 容量](#local-gpu-capacity)） |
| `--skip-env-setup` | — | — | 跳过环境设置（假定环境就绪）。集群路径（`run --profile`）还禁用提交主机 singularity SIF 拉取：环境缓存缺失的 singularity pull URI 必须预暂存或通过 `[cluster.singularity_sifs]` 映射，否则在任何作业提交前失败 |
| `--skip-ref-build` | — | — | 跳过自动参考/索引构建（假定已预构建）；本地和集群（`--profile`）均适用 |
| `--cache-dir` | — | — | 缓存环境设置状态的目录（小型就绪清单，按需重建）。已退役的运行后 `cache_max_age_days` 老化清扫会警告并指向 `oxo-flow env gc`，后者回收共享环境存储（`OXO_FLOW_ENV_STORE`）——不是此目录。HPC 集群路径（`run --profile`）此目录还缓存拉取的 singularity SIF（大文件；它和映射 SIF 路径必须位于计算节点共享文件系统），`env gc` 不删除它们——手动回收。`cluster submit` 无 `--cache-dir`，使用 `<workflow-dir>/.oxo-flow/env-cache` |
| `--resume-failed` | — | — | 仅恢复上次运行失败规则。还清除 `when` 门禁记录 `false` 规则的陈旧检查点条目（它们是跳过而非失败）；`status` 报告为 skipped 而非 failed |
| `--profile` | — | — | 执行配置名，从 `profiles/<NAME>.toml` 或 `profiles/<NAME>.oxoflow` 加载（见[执行配置](#execution-profiles)） |
| `--max-submitted` | — | 配置默认（`50`） | 同时在途集群作业数（覆盖配置 `max_submitted`） |
| `--provenance` | — | — | 跟踪输出文件校验和以供后续验证 |
| `--verify-outputs` | — | — | 验证检查点已完成规则的记录输出清单，重跑记录输出缺失、大小变化、内容变化或无哈希的规则——及其已完成下游。`resume` 默认应用；该标志让普通 `run`（如重试包装脚本）采用相同检查 |
| `--arg` | — | — | 旧形式：设置工作流配置值（`KEY=VALUE`）。可重复。见工作流格式中的 `[config]` |
| `--bundle` | — | — | 从已发布 bundle（`.tar.zst` 或 `.tar.gz`）执行。解压、验证校验和、显示资源需求并请求确认 |
| `--yes` | — | — | 运行 bundle 时跳过确认（非交互会话必需：CI、脚本、重定向输入或 `--json`） |
| `--ai-recover` | — | — | 规则失败时启用 AI 错误恢复（见 [AI 错误恢复](#ai-error-recovery-ai-recover)） |
| `--no-ai-recover` | — | — | 本次调用禁用 AI 错误恢复，包括工作流 `[ai] enabled` 自动检测。已验证修复循环向验证重跑传此标志，防止修复后运行再次启动修复循环（见 [AI 错误恢复](#ai-error-recovery-ai-recover)） |
| `--ai-max-retries` | — | `1` | `--ai-recover` 调用失败时最大 AI 恢复尝试次数（仅重试失败调用；0-100 整数，超出范围的值在参数解析时被拒绝）。限制**恢复**尝试；[`template`](template.md) 上生成侧 `--ai-max-retries`（默认 10，限制编排轮次）是独立参数 |
| `--apply-patch` | `FILE` | — | 必需规则失败时，从 `FILE` 应用**已审查**修复工作流，而非让 AI 决定修复。`FILE` 是完整 `.oxoflow` 文档（不是 diff）；通过与 AI 修复相同的 apply/validate/archive 路径写入，并获得相同一次性验证重跑和 `REPAIR_*` 契约。与 `--ai-recover` 互斥（失败关闭），被 `--no-ai-recover` 抑制（见[已审查补丁修复](#reviewed-patch-repair-apply-patch)） |
| `--samples` | — | 所有发现样本 | 样本选择：`@path` **替换**工作流样本，`+@path` **追加**（同名组合并、新组添加），按顺序应用——后续 `@path` 重置先前追加。名称**过滤**（工作流无样本时则**声明**），`first:N`（试点）和 `ready`（入口输入完整样本）**过滤**；过滤在每次表操作后应用并取**并集**（任一过滤器选中即保留）。可重复、逗号分隔 |
| `--rerun` | — | — | 强制重新执行本次运行规则（忽略最新检查）。本次运行外规则检查点记录保留 |
| `--no-report-snapshot` | — | — | 跳过运行后自动报告快照（见[报告快照](#report-snapshots)）；`resume` 有相同标志 |
| `--background` / `--detach` | — | — | 将运行分离到后台进程，并立即以 0 退出（见[后台运行（--background）](#background-runs-background)）；`--detach` 是别名 |
| `--allow-protected-drift` | — | — | 无视受保护树漂移继续：`[engine] protected_data_trees` 基线与磁盘树不再匹配时 `run` 拒绝执行；此标志是显式操作者覆盖（见[受保护数据树](#protected-data-trees-protected_data_trees)） |
| `--strict-envs` | — | — | 环境设置错误时硬失败，而非使用优雅 pixi 陈旧锁回退（见[陈旧 pixi.lock 回退](#stale-pixilock-fallback)）——适用于绝不能运行重新求解环境的 GxP 风格部署 |
| `--locked` | — | — | 强制工作流锁：任何规则执行前验证 `oxo-flow.lock`，缺失、陈旧或格式错误时失败关闭。工作流 `[engine] locked = true` 是持久形式（也覆盖 Web 启动/排队运行）；此 flag 优先。两者皆无时不读锁（见[工作流锁](#workflow-lock-locked)） |
| `--verbose` | `-v` | — | 启用调试级日志 |
| `--quiet` | — | — | 抑制信息性输出——控制台省略进度渲染、DAG 列表、逐规则完成行、工作流信息前言、执行事件 JSON 行和报告快照确认行；错误、警告和机器可读输出（`--json`）不受影响，归档的运行日志仍保留完整叙述与事件 |
| `--no-color` | — | — | 禁用彩色输出（同时遵循 `NO_COLOR` 环境变量） |

!!! note "集群驱动器不遵循的标志"
    在 `run --profile` 上，若干 `run` 标志被解析但不应用——引擎对实际传入的每个标志警告一次（完整表见[集群标志界面](../how-to/run-on-cluster.md#cluster-flag-surface)）。
    `--max-gpus`/`OXO_FLOW_MAX_GPUS` 是其中之一：GPU 分配由集群调度器负责，因此本地容量被忽略并警告，渲染 GPU 指令不变。此路径甚至不解析环境值，因此格式错误的 `OXO_FLOW_MAX_GPUS` 不会使 `--profile` 运行失败。
    `--provenance` 和 `--keep-going` 在那里受支持：校验和逐作业结算记录，与本地相同；默认情况下必需规则失败会取消每个在途作业且不派发下一波（排队独立规则保持未提交），而 `-k` 让已提交独立作业完成（失败规则依赖保持阻塞），运行仍非零退出——尽力而为规则使用 `required = false`。取消作业在 `status.json` 记录终止 `CANCELLED`。快速中止留下未运行规则时，终止错误指明原失败规则（仅当计费存储报告时带调度器退出码）；所有规则已终止时，运行从结算记录结束并报通用 `workflow execution failed`。两种情况下 `--json` 汇总和 `workflow_failed` webhook 仍报告结算计数。中断始终取消所有在途作业。逐作业 walltime 用规则 `time_limit`（或配置 `walltime`），资源限制交给逐规则 `[resources]` 和 `[cluster]` 配置。

### JSON 输出 {#json-output}

文档携带 `command`、`status`、`results` 计数和 `resources`。参数解析后**每条**退出路径都输出——完成、失败和中止（预检失败、预算超限、集群运行、普通失败中止、矛盾 flag 组合）——因此命令一旦启动，`--json` 使用方绝不会得到零字节。**例外：** clap 级解析错误（未知选项/子命令、缺少必需参数）退出 2，stderr 给出 clap 诊断且**无** JSON 文档；没有已解析命令可报告。`--json` 放在尾部 `KEY=VALUE` 覆盖之后仍被识别为全局标志；错放标志本身会被拒绝并给出可操作指引（命令标志应位于覆盖之前）。只有运行以零必需失败、无必需非可选规则被跳过可选上游直接或传递阻塞、且未中断时，`status` 才为 `"completed"`；其他退出均为 `"failed"`。`[resource_budget] max_cost` 上限停止的运行在汇总中报告结构化状态 `cost_budget_exceeded`；最后一次结算突破上限且无未派发工作的运行保留自身 `completed`/`failed` 状态，改为携带含最终累计的 `cost_budget` 详情对象。在 `on_unknown = "report"` 下累计未知而完成的运行同样携带 `cost_budget` 详情——`accrued: null`、问题 `unknown_rules`、`on_unknown: "report"` 和 `pending_ready: []`——因此无界残余在汇总中可见，而不只在账本中（见[限制资源使用](#limit-resource-usage)）。

`run_id` 和 `attempt_id` 是已记录的运行 id 和本次启动 id（见[运行谱系](../reference/run-lineage.md)）。如果命令在记录启动之前就已停止，则不存在这两个字段。

`results` 在本地和 `run --profile` 集群路径使用同一计数契约，包括中断和终止钩子计数：

- 每个已结算终止规则结果恰好进入一个主桶：`succeeded`、`skipped`、`failed` 或 `non_required_failed`。`blocked` 另计每条被上游依赖阻塞的规则。
- 被失败上游阻塞的规则——必需或尽力而为——计入 `skipped` 和 `blocked`。
- 被跳过可选链阻塞的必需非可选规则计入 `failed` 和 `blocked`；该链的 `required = false` 依赖仍为尽力而为，计入 `skipped` 和 `blocked`（见[带阻塞依赖的可选规则](#notes)）。
- `when` false 跳过、最新跳过或其他合法跳过仅计入 `skipped`，不阻塞依赖。
- 必需规则失败后快速中止时，仅被取消的规则为**未完成**，不是失败（issue #498/#1655）：检查点记录为 cancelled，排除所有主桶及 `Failed rules:`/阻塞列表，绝不加入 `failed_rules`。调度器侧抢占或 `when` 门禁取消按共享契约算失败。
- SIGINT/SIGTERM/SIGHUP 停止的运行退出 `128 + signum`，其 `--json` 汇总（及 `workflow_failed` webhook）携带信号到达前已结算规则加中断在途规则的真实计数，绝非全零。结算记录包括阻塞依赖和无 shell 跳过；本地和集群人类汇总一致列出失败与阻塞规则（`Failed rules:` 和 `Blocked rules (did not run):`）。成本预算停止和集群驱动器内部错误同样打印终止汇总并输出带结算计数的 `--json` 文档。

stderr 上的人类进度和结果输出**不**被抑制——此 flag 追加汇总，不切换到仅机器模式。

`resources` 列出每个有基准的规则（`rule`、`status`、`wall_time_secs`、`recorded_as`、`peak_rss_mb`、`cpu_seconds`、`retries`）——与报告 Benchmarks 表相同；中止路径和集群运行中为空（集群使用报告基于 sacct 的 Resource Accounting 部分）。`peak_rss_mb` 和 `cpu_seconds` 可为空：`null` 表示该规则未报告或未采样到该指标——未知绝非零，因此 `null` 不是 `0`（本地常见情况是 200 ms 采样器从未观测到的极短规则）。`recorded_as` 对实测执行为 `null`，对规则未在本次调用中运行的合成完成则为 `"outputs up-to-date"`（其 `wall_time_secs` 是 `0.0` 占位值，两个采样指标均为 `null`）。这与资源账本采用的同一条“未知绝非零”规则一致——见 [`report` → 未知绝非零](report.md#unknown-is-never-zero) 和 [`report` → 资源账本](report.md#resource-ledger-resource-ledger)。

已验证修复循环应用 AI 修复并运行验证重跑时（见 [AI 错误恢复](#ai-error-recovery-ai-recover)），文档还携带 `repair` 对象（`applied`、`session_id`、`rerun_attempted`、`rerun_succeeded`）。已验证修复（`rerun_succeeded: true`）状态为正常 `"completed"`——重跑以零失败完成工作流——计数描述最终状态（failed `0`、blocked `0`）；`repair` 用于区分已验证修复运行与干净通过。

逐实例 `when` 警告（当前为 **W047**：因求值时运行时文件原子不可用而丢弃的 `wildcard.<key>` / `{meta.<column>}` 门禁实例）增量出现在 `plan_warnings` 数组——仅非空时存在，因此不受影响的运行保持字节相同的 JSON。相同警告会在 stderr 打印规则、`wildcard.*` 和 `{meta.*}` 上下文/值、条件、展开后的具体缺失路径、生产者归因和变通方法。只有正向、非 pending 的缺失目标才提供预创建建议（`!file_exists(...)` 下的缺失目标已满足，故省略）。Pending 输出和 `produced_by` 使用具体实例化输出而非原始模板；陈旧 pending 输出——包括 `!(wc_lines('counts.txt') > 100)` 等否定读取器下——使用 pending 措辞且不提供预创建/`touch` 修复。运行时 `output_pattern` 使用方在运行中实例化被丢弃时记录相同警告，带运行时措辞（`during runtime output_pattern instantiation`），并包含在终止 `run --json` 文档中；重复展开对相同警告去重，每次最多保留 100 条。其他展开通配符的命令（`validate`、`lint`、`touch`、`dry-run --samples`）可能每进程打印一次追踪 W047 行。非通配符规则级 `when` 在执行时评估，不从计划过滤，绝不发出 W047。见[条件规则](../how-to/conditional-rules.md)。

### 快速参考 {#quick-reference}

常用标志一览——每个标志详见上方[选项](#options)表和下文。

| 目标 | 标志 |
|---|---|
| 先 dry-run / 检查计划 | `run` 前用 [`dry-run`](dry-run.md) |
| 并行与失败处理 | `--jobs`、`--keep-going`、`--retry`、`--timeout` |
| 运行部分工作流 | `--target` / `-t`、`--from-rule`、`--module` |
| 失败后恢复 | `--resume-failed`，或 [`resume`](resume.md) 命令 |
| 选择样本 | `--samples`（见[增量数据到达](#incremental-data-arrival-samples-ready)） |
| 强制重执行 | `--rerun` |
| 命令行配置值 | `[KEY=VALUE]...` 位置参数、`--arg KEY=VALUE`（见[配置覆盖](#config-overrides)） |
| 执行配置 / 集群 | `--profile`、`--max-submitted`（见[集群提交](#cluster-submission)） |
| 资源预算 | `--max-threads`、`--max-memory`、`--max-gpus`（本地 GPU 容量）、`[resource_budget]`（见[资源预算](../how-to/resource-tuning.md#resource-budgets)） |
| 机器可读输出 | `--json`（见 [JSON 输出](#json-output)） |
| 输出校验和 | `--provenance` |
| 分离运行 / 等待 | `--background` / `--detach`，然后 [`oxo-flow wait`](wait.md) |
| 更安静输出 | `--quiet`、`--verbose`、`--no-color` |

---

## 输出 {#output}

```
oxo-flow v0.39.0 — Rust-native bioinformatics pipeline engine
DAG: 5 rules in dependency order
  1. fastqc
  2. trim_reads
  3. bwa_align
  4. sort_bam
  5. call_variants
⠋ [00:15] [████████████░░░░░░░░] 3/5 ETA:0:00:42 (executing sort_bam)
  ✓ fastqc (2.1s)
  ✓ trim_reads (15.0s)
  ✓ bwa_align (42.3s)
  ✓ sort_bam (10.2s)
  ✓ call_variants (8.4s)

Done: 5 succeeded, 0 skipped, 0 failed
✓ 5 output files verified (118.3MB total)
```

进度条显示：

- 已用时间
- 当前位置 / 总规则数
- 预计剩余时间（ETA），以及当前执行规则
- 最终汇总行报告成功 / 跳过 / 失败数量

### 按模块分组输出 {#module-grouped-output}

由 `[[include]]` 模块组合的工作流将计划列表和失败汇总（`--keep-going` 完成汇总和快速中止汇总均如此）按模块标题分组，使组合流水线读作模块 → 规则，而非一长条扁平列表：

```
DAG: 6 rules in dependency order
  Preprocessing — 2 rules
    1. fastqc
    2. trim_reads
  Alignment — 3 rules
    3. bwa_align
    4. sort_bam
    5. markdup
  Main workflow — 1 rule
    6. report_summary
```

- 模块文件（`[[include]]`）规则归入模块显示标题；主文件声明的规则归入 `Main workflow`
- 归因使用 metro 图导出相同逻辑：`module::rule` 命名空间前缀优先，其次成员匹配；仅扩展成员名称的宿主规则可能落入该模块组（仅显示怪癖——边和执行不受影响）
- 组顺序遵循执行顺序首次出现，逐规则编号保持单一全局序列，计划位置仍可 grep
- 无模块工作流逐字节保留上述扁平列表——分组由结构选择，不是 flag

失败汇总同样分组：

```
Failed rules:
  Germline (1):
    ✗ haplotype_caller — exit code 1

Blocked rules (did not run):
  Germline (1):
    ⊘ joint_genotyper — depends on 'haplotype_caller'
  Main workflow (1):
    ⊘ qc_report — depends on 'joint_genotyper'
```

每行形态（`✗ name — reason`、`⊘ name — depends on 'dep'`）不变，解析运行日志的工具继续可用。

---

## 示例 {#examples}

### 自动发现运行（仅一个 .oxoflow 文件时） {#run-with-auto-discovery-when-only-one-oxoflow-file-exists}

```bash
# No need to specify the workflow file
oxo-flow run
```

### 使用 main.oxoflow 运行（优先发现） {#run-with-mainoxoflow-priority-discovery}

```bash
# If main.oxoflow exists, it's automatically used
oxo-flow run
```

### 显式工作流运行 {#run-with-explicit-workflow}

```bash
oxo-flow run pipeline.oxoflow
```

### 从仓库运行工作流（nextflow 风格） {#run-a-workflow-from-a-repository-nextflow-style}

公共 git 仓库可直接执行——无需 clone 或 bundle：

```bash
# Default branch — the gh: prefix is optional for github.com repositories
oxo-flow run owner/pipeline

# Pinned to a git tag or branch (@ref selects a git ref — unlike `pull`,
# where @tag means a GitHub Release bundle)
oxo-flow run owner/pipeline@v0.39.0

# The explicit forms work the same way (gh: can always be kept)
oxo-flow run gh:owner/pipeline
oxo-flow run gh:owner/pipeline@v0.39.0

# Any git URL or local repository directory
oxo-flow run https://example.com/team/pipeline.git

# A local checkout via file:// (must be an existing directory)
oxo-flow run file:///path/to/pipeline
```

裸 `owner/pipeline` 参数解释为 GitHub 仓库，除非它指代文件系统中的真实对象：存在的路径、以 `.` 开头或以 `.oxoflow` 结尾的参数始终视为本地工作流路径。仅单斜杠 `owner/name`——可带 `@ref` 和尾部 `.git`——映射到 `https://github.com/owner/name.git`。（因此缺失 `data/pipeline.oxoflow` 仍会报正常“工作流文件未找到”，而不是尝试 clone。）`https://…/*.git` URL 直接运行仓库；`file://<dir>` 运行现有本地 checkout。

仓库会 checkout 到当前目录下 `.oxo-flow/repos/<host>-<owner>-<name>`（如 `.oxo-flow/repos/github.com-owner-pipeline`）。后续运行会复用该目录；删除它会强制重新 clone。主机和所有者前缀可避免不同所有者/主机上的同名仓库共享 checkout。工作流文件自动发现（先 `main.oxoflow`）。clone 是只读缓存，因此仓库运行工作目录默认为**当前目录**——输出、检查点和工作目录锁落在数据旁，而非 clone 内。其余运行语义不变：`--samples`、`--rerun`、配置覆盖、`--workdir`、检查点感知 dry-run 预览等。

`github.com` clone 先尝试官方 URL，再自动尝试 `ghfast.top` / `gh-proxy.com` 镜像（见[中国镜像](../how-to/china-mirrors.md)）。

### 自定义工作目录 {#custom-working-directory}

工作流相对路径基于工作流文件目录解析——唯一解析基础。`--workdir` 不同于工作流目录时，引擎锚定工作流随附文件，使其从执行 cwd 仍有效：

- **环境**：相对 `conda` / `mamba` / `pixi` / `venv_requirements` 文件规范基于工作流目录解析。
- **规则脚本**：工作流相对脚本渲染为绝对（工作流根锚定），使 cwd = 工作目录的规则 shell 可执行。包括裸路径和解释器引导声明的脚本参数（`python scripts/x.py`、`bash scripts/x.sh`、`/usr/bin/env python scripts/x.py`）：仅脚本路径 token 锚定，解释器前缀和参数不变。shell 展开 token（`$PWD/…`、`~/…`、`$VAR`）交给 shell。
- **工作流来源文件**（零复制）：无规则生产的声明规则输入，加解释器脚本路径（`python scripts/x.py`），在运行启动时以**符号链接**物化到工作目录，指向工作流目录——仓库保留每份源文件单一副本。工作目录已有字节相同副本会被符号链接替换并提示；*不同*副本保留用于本次运行并警告（可能是有意覆盖）。shell 命令提及但无规则声明的仓库路径报告为说明——将其声明为规则输入即自动链接。样本就绪度（`--samples ready` 和 dry-run 报告）按同一来源视图判断外部输入——工作目录加链接 pass 实际物化的仓库文件。链接器跳过的输入（ancient、`expand_inputs_baked`、远程、`.oxo-flow/chunks`、`cleanup_chunks` 和 `[[references]]` 输出）、目录目标、含 `..` 的仓库相对目标（不链接——用规范化路径，如 `sub/../data/S1.fq` 保持未链接）、工作目录父链不可用（目标父链中非目录或悬空符号链接），以及单目录或位于工作流仓库内的工作目录均不计为已链接，因此就绪度与运行实际链接一致。仓库子符号链接（包括解析到仓库外的链接）仍支持，按解析目标链接。
- **工具索引伴随文件**（零复制）：工具按约定从链接文件路径自动派生伴随索引——`samtools faidx`/picard/GATK（`ref.fa.fai`、`ref.fa.dict`）、bwa（`ref.fa.amb/.ann/.bwt/.pac/.sa`）、minimap2（`.mmi`）和 bgzip/tabix/htsfile 索引（`.gzi`、`.tbi`、`.csi`、`.crai`、`.bai`）——与文件一并链接。这些路径从不出现在 shell 命令，静态分析无法看到；引擎链接工作流文件旁所有存在的此类伴随文件，除非规则自行生产伴随文件（专用索引规则保留所有权）。通过裸索引前缀驱动的工具（bowtie2 `-x index`）应直接将索引文件声明为规则输入。
- **`{input}` 和 `{log}`**：保持工作目录相对。输入从运行 cwd 寻址（新鲜度/可选输入门禁探测工作目录相对路径），引擎在工作目录下创建日志父目录。工作流消费数据放在工作目录（或传绝对路径）。
- **input_groups 磁盘扫描**：相对模式扫描工作流目录，向 `{input}` 输出工作流绝对路径。
- **参考来源**：`[references].source` 基于工作流目录解析；参考输出仍落在工作目录。
- **输出**：保持工作目录相对——它们是运行产物，与检查点和 `.oxo-flow` 状态一致落在工作目录。

这使工作流自包含：共享只读工作流（固定参考资源）只需将 `--workdir` 指向分析目录：

```bash
# Workflow lives in a central, read-only location; data and results
# belong to the current analysis directory
oxo-flow run /opt/pipelines/wgs.oxoflow --workdir .

# Outputs, .oxo-flow checkpoint, and lock all land in the workdir;
# dry-run/clean/report/resume accept --workdir too, and resume re-uses
# the workdir recorded in the checkpoint
```

### 并行执行 {#parallel-execution}

```bash
oxo-flow run pipeline.oxoflow -j 8
```

### 失败后继续 {#keep-going-on-failure}

```bash
oxo-flow run pipeline.oxoflow -j 4 -k
```

### 重试失败作业 {#retry-failed-jobs}

```bash
oxo-flow run pipeline.oxoflow -j 8 -r 2
```

### 运行指定目标 {#run-specific-targets}

```bash
oxo-flow run pipeline.oxoflow -t align -t sort
```

目标名可为前缀：`-t align` 匹配所有以 `align` 开头的规则（包括 `align_cohort_S1` 等展开实例名）。闭包遍历**实例化 DAG**——包括每目标及计划期 `when` 门禁后仍存活的全部上游，并完全跳过被 when 门禁的变体：有效配置下 `when` false 的变体绝不进入执行集，不拉入其上游，其（从未生产的）输出使用方也被剪除。显式指定 when-false 目标会报告它并以“nothing to run”中止，而非规划无法产出输出的运行。

目标也可为**声明输出产物**：`-t results/x.txt` 解析到声明该精确输出的规则，再运行它及上游闭包（原则 4 的反向设计形式）。匹配针对实例化计划的声明 `output` 字符串：具体展开路径（规则声明 `out/{sample}.txt` 且 `sample = "S1"` 时 `-t out/S1.txt`）解析到生产者，未展开模板本身（`-t 'out/{sample}.txt'`）不解析。多个实例共享模板时指定规则名，或传一个具体实例路径。两条不同规则声明同一输出时，产物目标有歧义，运行在执行前拒绝并注明两个生产者——改为显式选择规则名。

相同 when 感知闭包适用于**完整运行**（无 `--target`）和 `--module` 运行：使用方输入组无任何存活生产者（生产者全部 when-false、文件未预构建在磁盘、且组非 `optional = "any"`）时，带说明从计划移除——`rule '...' is unreachable — its upstream is when-gated false; removed from the full-run execution set`——而非在从未生产的文件上中途失败。when 门禁规则自身仍在计划中，由执行器恰好计为一次跳过。使用方烘焙 `expand_inputs` 列表如何在同一轮清理见[when 跳过实例](../reference/workflow-format.md#when-skipped-instances-and-downstream-consumers)。

### 设置逐作业超时 {#set-a-per-job-timeout}

```bash
# 3600 seconds, or equivalently:
oxo-flow run pipeline.oxoflow --timeout 1h
```

### 限制资源使用 {#limit-resource-usage}

```bash
# Use only 16 threads and 32GB memory
oxo-flow run pipeline.oxoflow --max-threads 16 --max-memory 32768
```

工作流可在 `[resource_budget]` 设置相同上限，使文件每次运行无需外部包装即受限：

```toml
[resource_budget]
max_threads = 16
max_memory = "32G"
```

同一部分可用可选 `max_cost` 表限制**花费**：按用户声明费率从资源账本累计，达到上限后停止调度新的就绪规则。

```toml
[resource_budget]
max_cost = { amount = 10.0, currency = "USD", cpu_second_rate = 0.0001, gb_second_rate = 0.00002 }
```

`amount` 和 `currency` 必需；`cpu_second_rate` / `gb_second_rate` 中至少一个存在。累计成本达到 `amount` 后不派发新规则；在途规则会如实结算（不杀死、不回滚）。当无在途规则且仍有 pending 规则时，运行以结构化状态 `cost_budget_exceeded` 中止，并注明方法、累计金额（或 “unknown”）、上限和未知剩余量。锁存停止优先于死锁诊断——阻塞于失败上游的规则是预算搁浅，不是 DAG 错误。若在最后一次结算时突破上限（无未派发工作），运行按自身计数结束，汇总携带 `cost_budget` 详情而非中止状态。账本绝不报告规则未生产的指标，因此依赖缺失指标的累计为 `null` 而非 `0`。默认 `on_unknown = "refuse"` 失败关闭；`on_unknown = "report"` 继续运行，并把无法界定的剩余量呈现到运行汇总（`cost_budget` 含 `accrued: null`、`unknown_rules`、`on_unknown: "report"`、`pending_ready: []`）、控制台（`Cost budget:` 行并列出问题规则）以及 `report --resource-ledger`。上限以内且累计已知的运行，以及无 `max_cost` 的工作流，不附带 `cost_budget` 详情，行为完全不变。见[资源预算](../how-to/resource-tuning.md#resource-budgets)。

### 本地 GPU 容量 {#local-gpu-capacity}

默认情况下 `resources.gpu` 和 `resources.gpu_spec` 在本地执行器中是**元数据**：声明绝不控制派发，因此两条 GPU 规则可并发并争用同一设备（本地执行器在此类规则启动时警告，`lint` 报告建议 `W044`）。传 `--max-gpus N`——或设置 `OXO_FLOW_MAX_GPUS=N`；flag 优先——将 GPU 需求变为**容量级**本地调度约束：

```bash
# At most one GPU-demanding rule runs at a time on this host
oxo-flow run pipeline.oxoflow --max-gpus 1

# Same cap from the environment (e.g. a wrapper or CI job)
OXO_FLOW_MAX_GPUS=2 oxo-flow run pipeline.oxoflow
```

- **先容量，后设备固定。** `N` 是并发运行规则可持有的 GPU 单元数；池不枚举主机。预留后，引擎分配最低空闲设备索引（`0..N-1`），并在规则 shell（及 `pre_exec` 钩子）中导出 `CUDA_VISIBLE_DEVICES` 和 `HIP_VISIBLE_DEVICES`，使两条并发 GPU 规则不会都落在设备 0。规则显式 `envvars` 优先。这是固定而非隔离：引擎不划分设备内存或计算，忽略可见性变量的工具仍能看到所有暴露设备。固定适用于主机进程后端（`system`、`conda`、`mamba`、`pixi`、`venv`、`modules`），并传入继承主机环境的 Singularity/Apptainer 容器。Docker 不将这些变量转发进容器；其 `environment.gpus` 控制设备暴露，且不计调度需求。
- **需求与预留。** 规则需求为 `max(resources.gpu, resources.gpu_spec.count)`——两字段是同一需求的替代拼写，绝不相加。预留为 `min(demand, N)`。需求超过 `N` 的规则预留整个池并独占运行。
- **所有终止路径释放。** 成功、失败和取消都归还**存储的**预留（绝非原始需求），超容量规则不会留下幽灵容量。
- **未设置或 `0` 禁用强制。** 未设置/`OXO_FLOW_MAX_GPUS=0` 保留历史纯元数据行为，与 `--max-threads`/`--max-memory` 约定一致；显式 `--max-gpus 0` **覆盖**已设 `OXO_FLOW_MAX_GPUS`——这是包装脚本或 CI 导出上限时的文档化退出方式。本地路径上非数字或负 `OXO_FLOW_MAX_GPUS` 是**硬错误**——拼写错误绝不会静默禁用上限。
- **仅本地。** 集群配置（`run --profile`）下 GPU 分配由调度器负责：flag/env 忽略并警告，渲染 GPU 指令不变。那里不解析值，因此格式错误环境绝不会使集群运行失败。
- **`resume` 和 `test --run`。** 两者都无 `--max-gpus`，但通过相同本地运行路径遵循 `OXO_FLOW_MAX_GPUS`。
- **逐运行，非全主机。** 池为进程本地：同一主机两个独立 `oxo-flow run` 不协调。协调需要主机守护进程。
- **不是 `environment.gpus`。** 环境 `gpus` 值是独立 docker 透传（`docker run --gpus`），不计调度需求。

### 缓存环境设置 {#cache-environment-setup}

```bash
# Cache environment setup state for faster subsequent runs
oxo-flow run pipeline.oxoflow --cache-dir .oxo-flow/cache
```

缓存**不**自动老化——`--cache-dir` 仅选择环境设置状态位置，状态是小型就绪清单，条目缺失时下次运行自行重建。HPC 集群路径（`run --profile`）上 `--cache-dir` 还缓存拉取的 singularity SIF（`<cache-dir>/<derived>.sif` 及 `.source.json` 伴随文件）：它们是大文件，目录必须位于计算节点共享文件系统，`oxo-flow env gc` **不**删除它们——手动回收。`cluster submit` 无 `--cache-dir`；使用 `<workflow-dir>/.oxo-flow/env-cache`（也缓存 SIF）。环境磁盘占用主要部分应针对共享环境存储回收：运行 `oxo-flow env gc`（见 [env](env.md)），按 `--min-age-days` 门限（默认 90）收集 `OXO_FLOW_ENV_STORE` 目录，使近期运行仍可能引用的条目保留。

!!! note "已移除：`cache_max_age_days`"

    旧版本在每次运行后按工作流配置键 `cache_max_age_days` 清扫此缓存。该机制已退役，改为显式、存储感知的 `oxo-flow env gc`。仍声明该键的工作流现在触发一次指向 `env gc` 的警告；该键无效。

### 跳过环境设置（环境已预构建时） {#skip-environment-setup-when-environments-are-pre-built}

```bash
oxo-flow run pipeline.oxoflow --skip-env-setup
```

集群路径（`run --profile`）上 `--skip-env-setup` 还禁用提交主机 singularity SIF 拉取：环境缓存缺失的 pull URI 必须预暂存或通过 `[cluster.singularity_sifs]` 映射（预暂存 SIF 和映射仍解析），否则在任何作业提交前失败。

### 共享环境存储（pixi/venv，可选） {#shared-environment-store-pixivenv-opt-in}

Pixi 和 venv 环境可按**内容键**在共享存储中物化一次。这是可选功能：将 `$OXO_FLOW_ENV_STORE` 设为非空路径即激活（位置**就是**激活方式）；未设置时环境仍自包含在各工作流树内，与该存储出现前完全一致。启用后，工作流树只保存指向存储的符号链接：同一流水线的十个 checkout 共享一个环境，而不是下载十次。存储目录被删除会自愈——下次运行检测断链并重建。用 [`oxo-flow env gc`](env.md#env-gc) 清理无引用环境。Conda、Docker、Singularity 保持原生缓存布局且不受影响——存储按设计仅用于 pixi/venv（理由见 [`env` 命令](env.md#notes)：conda 命名环境已共享中央 prefix，conda prefix 不可重定位，容器使用自己的 registry，模块来自集群）。

### 后端预检：缺失环境后端时快速失败 {#backend-preflight-fail-fast-on-a-missing-environment-backend}

DAG 构建后、任何规则执行前，`run` 会验证待执行规则中的每个唯一环境规范——每个规范验证一次（规则模板跨 N 个样本 fan-out 时复用同一规范，大队列的规范集也很小）。必需后端二进制缺失（`conda`/`mamba`/`pixi`/`docker`/`singularity`/`modules`），或声明的 HPC 模块无法在本主机解析时，运行会在执行任何内容前中止：

```
2 environment backends required by pending rules are unavailable; no rules were run:
  - conda: conda is not installed or not in PATH — required by 3 pending rules, e.g. `bwa_align` (environment: envs/alignment.yaml); install conda and ensure it is on PATH
  - pixi: pixi is not installed or not in PATH — required by 1 pending rule, e.g. `report` (environment: pixi.toml); install pixi (https://pixi.sh) and ensure it is on PATH
```

共享同一损坏规范的规则，以及不同规范产生相同后端缺失消息的，合并为单条——每行一个根因，带待执行规则数、示例规则、主规范和模式感知修复提示。没有执行，因此 `--json` 汇总仍报告 `failed`、零计数。逐后端检查见[故障排查 — 环境问题](../how-to/troubleshooting.md#environment-issues)。

修复取决于规范**为何**失败：

- **规范文件未找到**（pixi 清单或 conda/mamba YAML）：规范基于工作流目录解析（与执行器相同基础），提示在解析路径创建文件或修正规则路径——文件本身缺失时安装后端无用。静态规范检查仅适用于实际参与选择竞争的候选（issue #1649）：首个主机可用候选，或全部不可用时的每个合格候选。被排除或未使用回退不能因未选文件使运行失败；选中候选缺清单则失败关闭。
- **后端二进制缺失**（清单存在，或后端因其他原因无法定位）：提示逐后端安装建议（`install pixi (https://pixi.sh) and ensure it is on PATH` 等）。
- **HPC 模块未解析**（issue #1656）：`modules` 环境预检按声明顺序通过主机模块系统、在规则 shell 环境策略（`PATH`/`HOME`/`LANG`/`LC_*`、`OXO_FLOW_ENV_PASSTHROUGH`、声明 `envvars`）下逐个加载，并在失败条目中注明每个不可解析模块及原因；提示修正模块名、`MODULEPATH` 或规则 `envvars`。同时检查退出状态和捕获失败诊断（捕获旧式零退出错误，如 `ERROR:150` 冲突、前提失败，以及 `command not found`、`not found`、`no such`、`bad shell`、`bad option`、`not loaded`、`missing`、`unavailable` 等规范包装器诊断）；退出 0 时仅显式/错误形态诊断失败，因此良性横幅如 `requires glibc/2.28`、无失败上下文的成功标记 `depends on glibc/2.28`、`no error`、`conflict resolved`/`conflicts have been resolved`、`fail-safe` 或任一侧零计数均通过，而裸 `conflicts with`/`depends on` 诊断失败。探测按规则环境 + 模块列表缓存，受 `OXO_FLOW_MODULE_PROBE_TIMEOUT_SECS` 限制（默认 30 秒，上限 86400 秒）；版本探测要求版本形态响应（`Modules Release`、`VERSION=`、Lmod/Lua，或版本关键词配数字如 `Modules 5.0`；裸数字拒绝），拒绝裸错误词，并从 shell 优先探测退出状态检测仅 direct-only `modulecmd` 包装器。Bootstrap 在可记录环境就绪前于阻塞池重新验证。已找到但损坏的模块包装器与缺失模块系统分开报告（修复包装器提示注明模块命令，超时注明 `OXO_FLOW_MODULE_PROBE_TIMEOUT_SECS`）；无模块系统主机保持既有诊断；旧 Environment Modules 3.x 版本响应（退出 1 但响应体有效 `VERSION=...`）接受。

使用 `environment.prefer = [...]`（issue #1605）时，预检按优先级遍历候选，选中候选有静态规范缺陷（conda/mamba YAML 缺失/无效、pixi 清单缺失）或**无**允许后端可用时失败，列出尝试的每个候选及原因；失败条目含 `candidates = [...]`。`OXO_FLOW_ENV_PREFER` > `[cluster] environment_prefer` 替换作者顺序并限制资格（排除所有声明后端时失败关闭）。静态检查仅针对竞争候选——首个主机可用候选，或全部不可用时的每个合格候选——因此被排除/未使用回退不能因未选文件使运行失败。多后端规范无显式 `prefer` 顺序在任何后端探测前于计划期拒绝为 [E026](../reference/glossary.md#diagnostic-codes)。实际包装规则的后端记录在检查点行（`rule_runs.<rule>.selected_backend`），由 `report` 命名（`Selected backend <rule>`），切换它（作者 `prefer` 变化或操作者覆盖）像其他环境变化一样通过规则指纹使已完成规则失效。

这是运行时安全网。`validate` 和 `plan`/dry-run 使用相同候选选择逻辑预先检查环境规范文件（错误 [E019](../reference/glossary.md#diagnostic-codes)），因此不参与竞争的清单（被排除/未使用回退）不报告；`run` 保留检查，因为规范文件可能在 validate 与 run 之间创建。

### 陈旧 pixi.lock 回退 {#stale-pixilock-fallback}

提交的 `pixi.lock` 固定精确包构建。上游 channel 后来移除某构建时（bioconda 偶尔如此——旧构建消失），基于锁的 `pixi install` 以获取错误失败（`failed to fetch … 404 Not Found`），使用该环境的每次运行都失败，直到手动更新锁。

`run` 自动恢复。pixi 设置以此获取特征失败且清单旁有提交的 `pixi.lock` 时，执行器：

1. 删除提交的锁并重跑设置，使 pixi 从清单重新求解。
2. 将新方案保存为提交锁旁 `pixi.lock.new`（绝不静默覆盖）。
3. 逐字节恢复提交的 `pixi.lock`。
4. 大声警告包级差异（旧锁与新求解），并将运行环境可复现性标记为**降级**——报告环境部分带 `Environment Reproducibility: degraded …` 披露（见[报告](#report-snapshots)）。

运行在重新求解环境上继续：规则命令用 `pixi run --as-is` 包装，跳过针对上游 channel 重新验证提交锁——恢复的锁仍固定已消失构建，默认包装会以同一 404 使规则失败。降级标记持久化在环境缓存（`environment_cache.json` 旁 `pixi_degraded.json`），后续运行继续 `--as-is`：完全跳过设置（环境已物化且缓存就绪），但报告仍披露**降级**可复现性。

采用新锁时，用 `pixi.lock.new` 替换 `pixi.lock` 并提交。环境缓存键包含锁内容，因此陈旧降级标记不再匹配，下次运行恢复正常锁验证包装——无需手动清理。

`--strict-envs` 完全禁用回退：陈旧锁失败保持当前硬错误，并提示手动刷新锁。适用于绝不能运行重新求解环境的 GxP 风格部署。

!!! note "回退不做什么"

    确定性求解器冲突（`failed to solve requirements`）**不可**恢复——重新求解仍会同一冲突——因此立即失败。回退仅在有提交锁时针对获取失败（HTTP 404/410 或等价）触发。

### 传入配置值 {#pass-config-values}

工作流 `[config]` 每个键（包括声明式 `key = { default = …, required = …, … }`）都可由 CLI 覆盖——无需额外声明 flag：

```bash
# Direct flag form
oxo-flow run pipeline.oxoflow --database refs/nt

# Attached form
oxo-flow run pipeline.oxoflow --database=refs/nt

# Key=value form directly after the workflow file
oxo-flow run pipeline.oxoflow database=refs/nt threshold=1e-3

# Legacy --arg form (still supported)
oxo-flow run pipeline.oxoflow --arg database=refs/nt --arg threshold=1e-3

# Empty string = explicit derive-if-empty override
oxo-flow run pipeline.oxoflow gene_bed=
oxo-flow run pipeline.oxoflow --gene_bed ""
```

因 `{config.*}` 可插入工作流 shell 命令，含 shell 元字符（`$`、反引号、`;`、`|`、`&`、`<`、`>`、`\`、`#` 或换行/制表符等控制字符）的覆盖在任何规则规划前拒绝；空格、单引号、普通双引号和其他标点接受。工作流作者 `[config]` 默认值不受此覆盖检查。接受值仍按作者方式插值，因此引号和空格可改变参数边界或被当作 shell 语法；残余风险是参数边界/通配符变化，不是任意命令执行。

`sensitive = true` 键受相同检查：值在路由到子进程环境前插入命令，因此先应用拒绝列表。含 shell 元字符的 secret 必须通过环境或配置的主密钥密封存储提供，而非 `--arg` 覆盖。

!!! note "覆盖或规则拼写错误的 Did-you-mean 提示"

    `--KEY VALUE` 覆盖和 `--rule` 目标的拼写错误会被诊断，而非仅拒绝。未在 `[config]` 声明且从未作为 `{config.KEY}` 引用的覆盖键，按编辑距离建议最近声明键：

    ```console
    oxo-flow run pipeline.oxoflow --samplename S1
    Warning: override 'samplename' is not a declared [config] key and the
      workflow never references {config.samplename} — did you mean
      'sample_name'? No rule expands it, but the value is still recorded in
      the run's config snapshot (and any lockfile), so changing or dropping
      it later shows as config drift.
    ```

    该警告如实说明记录行为：未声明的覆盖会进入有效配置、检查点的 `config_snapshot` 以及 `lock` 的配置快照，因此之后不带它的运行会对该键报告 `Config drift`（`run --locked` 则失败 `LOCK-002`/`LOCK-003`）。只有工作流从未引用的键才会得到此警告——规则以 `{config.KEY}` 引用的键是文档化的逃生舱，保持静默。

    相同启发式驱动 `--rule` 建议（`oxo-flow debug workflow.oxoflow --rule <typo>` 列出最近规则名）和引擎规则未找到错误（`when`/`input` 引用缺失时列出可用规则，排序且最多十个）。提示逻辑在核心中仅一份（`edit_distance`）——CLI 与引擎对“最近”定义始终一致。

!!! note "空值选择 derive-if-empty 分支"

    **空**值被接受，并以空字符串覆盖配置键。自动派生值的流水线用 `[ -n "{config.gene_bed}" ]` 分支——传 `gene_bed=` 强制关闭该分支（例如从新参考重新派生，而非复用声明默认路径）。只有*键*必须非空；单独 `=value` 是语法错误。

!!! note "顺序：run 标志在覆盖之前"

    `run` 标志（`--json`、`--rerun`、`--samples`、`-j` 等）必须位于位置参数 `KEY=VALUE` 覆盖**之前**——覆盖列表在尾部，因此之后输入 flag 会得到可操作指引：

    ```console
    oxo-flow run pipeline.oxoflow min_quality=30 --json
    '--json' is a command flag, not a config override.
      Command flags must come before KEY=VALUE overrides, e.g.:
      oxo-flow run <workflow.oxoflow> --json min_quality=30
      For a config key that itself starts with dashes, use --arg KEY=VALUE
      (also placed before positional overrides).
    ```

### 执行配置 {#execution-profiles}

`--profile <NAME>` 为运行应用可复用配置补充。配置是放在工作流自身 `profiles/` 目录的普通 TOML（或 `.oxoflow`）文件；先尝试 `.toml`：

```console
<workflow-dir>/profiles/<NAME>.toml     # preferred
<workflow-dir>/profiles/<NAME>.oxoflow
```

名称只是文件名——无内置含义。配置*内容*决定效果：`[config]`/`[defaults]` 块补充配置，`[cluster]` 块额外将执行路由到调度器（见[集群提交](#cluster-submission)）。将配置命名为 `conda` 或 `slurm` 是约定而非机制——计算环境由规则 `[rules.environment]` 声明，独立于配置。

```toml
# profiles/cluster.toml
[config]
threads = "32"
memory_mb = "128000"
```

```bash
oxo-flow run pipeline.oxoflow --profile cluster
```

默认情况下配置 `[config]` 表**填充工作流未自行设置的键**——工作流已有值绝不覆盖。这使一个工作流携带逐环境回退默认值（笔记本、集群、云）。需要配置*替换*工作流值时，在工作流 `[workflow]` 部分声明 `profile_mode = "override"`（深合并：嵌套表递归合并，标量和数组替换）——经典“集群配置切换线程/内存”场景：

```toml
[workflow]
name = "rnaseq"
profile_mode = "override"   # fill | override (default: fill)
```

命名配置文件不存在时，`run`（和 `dry-run`）**大声失败**，非零退出并列出 `profiles/` 中所有可用配置——拼错 `--profile` 绝不能静默使用工作流自身配置。文件存在但 TOML 解析或合并失败也适用相同硬错误。

#### 集群提交 {#cluster-submission}

配置同时带 `[cluster]` 块时，`run --profile` 提交给调度器而非本地执行。两个条件均必需——`[cluster]` 生效**且**指定配置；仅加任一个都不会改变既有本地运行。

通配符展开后规则变为作业，因此 100 样本 scatter 是 100 个作业，依赖按实例串联。运行最多同时提交 `max_submitted` 个（可行时分组为调度器数组），跟踪至完成，并像本地一样写检查点。检查点还记录运行配置/后端/队列及每个接受作业的调度器 ID，结算时移除——这是 [`resume`](resume.md#cluster-runs-re-attach-or-abandon) 重新附着崩溃运行活跃作业（或放弃它们）而非重复执行的证据。

文件型 HPC 调度器（SLURM、PBS、SGE、LSF）上，singularity pull URI（`docker://`、`https://` 等）在提交任何脚本前于提交主机解析为本地 SIF 路径——考虑镜像源拉取到 `<env-cache>/<derived>.sif`、使用那里预暂存 SIF，或通过 `[cluster.singularity_sifs]` 配置键映射以支持气隙站点——脚本渲染本地 SIF 路径，使计算节点无需 registry。失败在提交前中止（失败关闭）。见[集群运行 — 环境包装](../how-to/run-on-cluster.md#environment-wrapping)。

完整内容——`[cluster]` TOML 参考和驱动器默认回退、配置查找规则、提交主机 SIF 解析的 `[cluster.singularity_sifs]`、作业脚本 `TMPDIR` 导出、共享 `checkpoint = true` / `localrule = true` / `scratch = true` 计划期拒绝（`cluster submit` 和集群路由 `dry-run --profile` 也强制，issue #1659，when-false 一致剪除，延迟 `output_pattern` 使用方模板在预览/提交界面按模板检查、在 `run --profile` 按发现实例检查）、作业数组、运行目录布局、`status.json` 记录及中断/重新附着语义——见 [`cluster`](cluster.md) 页的[集群提交](cluster.md#cluster-submission-run-profile)。该路径解析但丢弃的 `run` 标志（`--retry`、`--timeout`、`--max-threads`/`--max-memory`、`--max-gpus` / `OXO_FLOW_MAX_GPUS`）见表[集群标志界面](../how-to/run-on-cluster.md#cluster-flag-surface)（`--provenance` 和 `--keep-going` 在那里受支持——校验和逐作业结算记录，`-k` 让在途独立任务在必需失败后继续）。`[[references]]` 自动构建在提交任何作业前于提交主机物化（与本地相同共享辅助函数；构建失败提交前中止，`--skip-ref-build` 在那里也跳过——issue #1580）。

集群调度器提交（SLURM、PBS、SGE、LSF、Kubernetes、AWS Batch、GCP Batch、Tencent Batch）单独配置——见 [`cluster`](cluster.md) 命令。

### 部分模块运行（`--module`） {#partial-module-runs-module}

组合工作流（如 clindet 等临床流水线：多个 `[[include]]` 模块串联）可只运行**一个**模块及其声明输入的生产者：

```bash
# run only the germline module (rules/20_germline.oxoflow) of a composed
# clinical pipeline — the module name defaults to the include's file stem
oxo-flow run main.oxoflow --module 20_germline

# multiple modules + rule targets union together
oxo-flow run main.oxoflow --module 20_germline --module 30_vcf_norm -t report
```

闭包为模块规则 + 每个生产其声明具体契约输入的宿主规则；上游 DAG 依赖通过常规目标机制纳入。闭包**感知 when**：共享输出路径、由互补 `when` 门禁控制的两规则解析到可满足者——有效配置下模板 `when` false 的规则绝不占据生产者槽位，fan-out 时通配符门禁实例全部剪除的成员从闭包移除（其名在实例化 DAG 中无节点）。未知模块名失败并列出已知模块。`dry-run --module` 预览相同集合。

相同 when 感知覆盖 `-t`/`--module` 运行的预检源门禁：唯一剩余生产者实例在 fan-out 时被 `when` 否决导致的缺失输入不门禁运行。展开将这些否决实例的声明输出记录在 `when_skipped_outputs`，门禁豁免其中发现的任何缺失模式——比较时配置展开，因此带 `{config.*}` 的记录模式匹配展开后的门禁形态。该文件属于本队列绝不会运行的规则，而非所选闭包的死源。

### 运行目录布局 {#run-directory-layout}

集群运行将作业脚本、调度器 ID 和逐作业状态放在 `.oxo-flow/runs/<timestamp>/`——见 [`cluster`](cluster.md) 页的[运行目录布局](cluster.md#run-directory-layout)。

### 已完成作业记录内容 {#what-a-finished-job-records}

集群作业将调度器计费数据（排队等待、退出码、耗时、峰值 RSS、CPU 秒数）记录到逐作业 `status.json`；站点计费存储未报告的字段省略而非猜测。记录格式、计费差异注意事项和中断/重新附着语义见[已完成作业记录内容](cluster.md#what-a-finished-job-records)。

每条执行规则——本地或集群——还将规范 `resource_usage` 记录持久化到检查点：精确峰值 RSS 字节、来源报告时的 I/O 字节（Linux `/proc/<pid>/io`、`sacct` 磁盘平均值）、调度等待、节点/核分配，以及每个数值背后的后端/工具/原始字段。由 `oxo-flow report --resource-ledger` 复用（见 [`report`](report.md#resource-ledger-resource-ledger)）；无来源报告值保持缺失，绝非 `0`。相同记录驱动 `[resource_budget] max_cost` 强制：声明预算从账本 CPU 秒和 GB 秒累计，达到上限停止派发新规则——见[限制资源使用](#limit-resource-usage)。

### 失败规则输出回滚 {#failed-rule-output-rollback}

失败规则的声明输出被回滚：尝试创建的文件删除，已有文件移为 `*.oxo-failed`（`protected_output` 声明的受保护输出绝不动）。失败消息注明回滚文件，因此两声明输出只创建一个就失败的规则会同时显示缺失文件和已移除文件：

```text
[oxo-flow] output validation failed: 1 declared output(s) not found: …/merge.vcf
[oxo-flow] declared outputs of the failed rule are rolled back
  (deleted or moved aside as *.oxo-failed): …/merge.vcf.idx
```

### 输出符号链接（`W046`） {#output-symlinks-w046}

本地 CLI 和 Slurm 输出验证接受目标存在的声明输出符号链接（悬空目标按缺失声明输出失败），但绝对目标或含 `..` 的目标不能跨越传输结果边界：bundle 提取、`oxo-flow pull` 和 Web 远程结果拉取拒绝并使整个提取失败，Web 文件服务绝不跟随符号链接。因此规则产出——或按最新复用——带绝对/`..` 目标的声明输出符号链接时，输出验证记录 `W046` 警告（并加入规则捕获 stderr）；集群计划复用和结算/接纳记录相同警告。`validate`、`lint`、`dry-run` 和 Web `POST /api/pipelines/validate` 对已存在的具体声明输出呈现 `W046`（精确输出字段见各命令）；通配符/`output_pattern` 模板、`scratch = true` 规则和新运行运行时创建的符号链接不做预检。写普通文件（复制或 reflink 目标）使工作流可移植；无 `..` 的树内相对符号链接可由归档原样提取，但 Web API 仍不提供。完整策略与修复见[符号链接输出策略](../how-to/run-on-cluster.md#symlink-outputs-policy)。

### 占位符验证（默认严格） {#placeholder-validation-strict-by-default}

扫描每条执行规则渲染命令中残留的引擎占位符——`{sample}`、`{group}`、`{pair_id}`、`{experiment}`、`{control}`、`{tumor}`、`{normal}`、`{chunks}`、`{log}`、`{log[0]}`、`{threads}`、`{memory}`、`{effective_threads}`、`{effective_memory_mb}`、`{meta.<column>}`、`{config.<key>}`、`{params.<key>}`、`{input…}`、`{output…}`、`{wildcard.*}` 和 `{values.*}`。此类 token 无绑定值，shell 会收到字面花括号文本，工具在看似有效的路径上失败。规则在 **shell 启动前**失败：

```text
✗ rule 'align_reads' failed: unresolved placeholder(s) {meta.bam} reached
  the rendered command — … Fix: give the rule a sample-domain binding, or
  add `singleton = true` for an intentional constant-metadata read. …
```

修复提示按类别（声明 `[config]` 键、检查 `{input[N]}` 索引、添加样本域来源等）。下游工作流迁移期有两个逃生口：

- 工作流 `[engine] strict_placeholders = false`，或
- 环境 `OXO_FLOW_STRICT_PLACEHOLDERS=0`（每次调用优先）。

两者恢复历史仅警告行为。`singleton = true` 为有意单实例 `{meta.*}` 读取静默静态 W041，但**不**放宽运行时门禁：渲染后仍残留的 `{meta.*}`（多行元数据且无 sample 类绑定）仍致命。单行元数据表是受支持的常量读取；工作流常量用 `{config.<key>}`。`{sample}`/`{group}` 残留始终致命。声明**输出路径**也检查：其中未解析占位符即使 singleton 也致命——以 token 命名的字面文件绝非有效产物。上述 strict 开关也恢复该命名空间输出路径检查的仅警告行为（裸通配符输出门禁是独立、始终启用的正确性检查）。

Shell `${...}` 参数展开（`${#parts[@]}`、`${ch##*.clones_}`）**不是**引擎语法，门禁绝不视为占位符。但模板渲染是文本式的：`${...}` 内的**已绑定**名称会像其他 token 一样替换（`${sample}` 渲染为 `$<sample value>`），因此 shell 变量名不要与扇出变量冲突。花括号组（`{ echo hi; }`）和花括号展开（`{1..10}`、`{a,b}`）同样是 shell 文本。两种现实误报需要转义：打印引擎 token 的 Python f-string（`python3 -c 'print(f"{sample}")'`——改写 `f"{{sample}}"`）和 shell 字面量（`\{sample\}`）。在宿主语言中转义左花括号（bash `\{`、Python f-string `{{`）或分段构造字面量；`$` 前缀和反斜杠转义花括号绝不标记。`lint` 将静态诊断报告为 [W041](../reference/glossary.md#diagnostic-codes)——规则引用样本域却无绑定来源。

### 未定义配置变量在计划期失败 {#undefined-config-variables-fail-at-plan-time}

独立于上述运行时门禁，规则引用任何地方都未定义的 `{config.<key>}` 时，`run` 和 `dry-run` 在**任何规则规划前**硬失败——不在 `[config]`、不由 CLI 提供、也非引擎注入键（`samples_list`、`paired_pairs_count` 等）。扫描覆盖 shell 命令、脚本路径、输入/输出路径、`log`、`benchmark`、`output_pattern`、生命周期钩子和 `when` 条件：

```text
Error: workflow references undefined config variables — fix before running:
  rule 'align_reads': shell command references undefined config variable
  'refence' (define 'refence' in the [config] section)
```

此计划期门禁**不受** `[engine] strict_placeholders` 或 `OXO_FLOW_STRICT_PLACEHOLDERS=0` 控制——这些开关只软化上述执行时渲染命令扫描。未定义键无值可警告，因此运行在 DAG 构建前中止。`validate` 和 `lint` 以静态 [E005](../reference/glossary.md#diagnostic-codes) 呈现相同问题，因此文档化的 validate → dry-run → run 路径会先捕获。

同一计划期门禁还会拒绝无效的 `when` 条件——未识别的裸标识符（E018）或格式错误的 `regex_extract(...)`（W030）或 `json_value(...)`（W048）调用——标题为 `workflow has invalid when conditions — fix before running: …`；而非数值的 `len(config.<key>)` 比较（W029）仅限 lint：门控求值为 false，规则正常跳过。

### 未绑定保留占位符在计划期失败 {#unbound-reserved-placeholders-fail-at-plan-time}

`run` 和 `dry-run` 还在 **DAG 构建前**拒绝引用未声明任何来源的引擎保留占位符的规则：无 `log =` 的 `{log}`/`{log[0]}`、无内存的 `{memory}`、transform combine shell 外的 `{chunks}`，或无 `[[values]]` 表或规则扇出绑定可提供的 `{values.<name>}`（`envvars` 值、字符串参数值和 `benchmark` 路径绝不接受命名空间展开，因此即使表或绑定提供名称，token 在这些位置仍拒绝）。扫描覆盖执行时门禁实际检查的界面（shell、脚本路径、钩子、`log`/`benchmark`、transform map/combine shell），加 `envvars` 值、引用的字符串参数、经 `{input}`/`{input[i]}`/`{input.<key>}` 插值的输入模式和输出路径——保留 token 永远无法替换的界面。N > 0 的 `{log[N]}` 始终拒绝，因为只渲染 `{log}`/`{log[0]}`。扇出通配符与保留 token 同名（scatter 变量、`[[sample_groups]]` 元数据列、`[[pairs]]` 键、`[[values]]` 表、模式捕获）时在展开中绑定并抑制发现——但仅当规则扇出的**每个**组合都绑定，因此仅部分 `[[sample_groups]]`/`[[pairs]]` 条目声明的元数据列不豁免缺失实例（模型跟随实际物化组合，含逐规则 `when` 过滤）。`validate`/`lint` 以静态 E024 错误报告相同谓词，Web 准入以相同 `400 RUN_ERROR` 拒绝。

与上述 [E005](../reference/glossary.md#diagnostic-codes) 门禁不同，此门禁**遵循迁移逃生口**：`[engine] strict_placeholders = false`（或 `OXO_FLOW_STRICT_PLACEHOLDERS=0`）时计划期门禁打印警告，命令/envvars/参数/输入 token 以字面文本执行，与执行时仅警告模式一致。例外是**输出路径**中的裸引擎保留 token（`{log}`、`{memory}`、`{chunks}`、`{threads}`、`{effective_threads}`、`{effective_memory_mb}`、`{input}`、`{output}`）：输出路径门禁无条件拒绝，因此无论开关如何计划期门禁均失败关闭（没有设置能让该运行成功）。

### 执行已发布 bundle {#execute-a-published-bundle}

```bash
# Run from a bundle (extracts, verifies checksums, shows resource requirements,
# then prompts for confirmation — requires an interactive terminal on both
# stdin and stderr)
oxo-flow run --bundle pipeline-bundle.tar.zst -j 16

# Skip confirmation for CI/scripts (also required when stdin is redirected
# or with --json, which is always non-interactive)
oxo-flow run --bundle pipeline-bundle.tar.zst -j 16 --yes

# .tar.gz format also supported
oxo-flow run --bundle pipeline-bundle.tar.gz -j 16 --yes

# Pull from remote and execute in one step
oxo-flow pull gh:user/repo@v1 && oxo-flow run --bundle repo-bundle.tar.zst -j 16 --yes
```

使用 `publish --sign-key` 发布的 bundle 带 ed25519 清单签名。`run --bundle` 在校验和后验证，清单或签名被改则在执行前中止；未签名 bundle 保持仅校验和行为（见 `publish` → Bundle Signing）。

### 试点运行与扩展 {#pilot-runs-and-scale-up}

大队列先在子集上快速试点；检查点随后在扩展时跳过试点样本。`--samples` 需要*具有*样本维度的工作流（`sample_pattern`、`[[sample_groups]]`、`sample_groups_file` 或 `[[pairs]]`）：没有的工作流以 `--samples matched no samples in this workflow` 拒绝。

```bash
# Pilot: run the full pipeline on the first 2 samples only
oxo-flow run pipeline.oxoflow --samples first:2

# Or name the pilot samples explicitly (combines with first:N)
oxo-flow run pipeline.oxoflow --samples first:2,NA12899

# Scale up: no flag needed — completed samples are skipped automatically
oxo-flow run pipeline.oxoflow

# Preview the pilot plan without executing — with a checkpoint present,
# dry-run also predicts what will actually re-run (and what stays
# protected); see dry-run's "Checkpoint-Aware Rerun Preview"
oxo-flow dry-run pipeline.oxoflow --samples first:2

# Fix a config bug found by the pilot — only affected rules re-run
# automatically (see "Config changes" below); use --rerun to force everything
oxo-flow run pipeline.oxoflow --rerun
```

`--samples` 过滤每个样本来源（样本组、`sample_pattern` 发现、实验/对照配对）。`--rerun` 即使输出最新也重新执行*本次*运行选定规则——与 `--samples` 同用可只重跑试点子集并保留其他样本完成记录。

`--samples` 运行后打印**试点汇总**：运行样本、耗时、逐样本时间和全队列线性预测。科学预检发现报告为**不同发现及其实例计数**——每样本出现一次的模板规则显示 `1 distinct finding (3 instance(s))`，而非 `3 finding(s)`。工作流启用 `[ai]` 时自动追加通俗试点报告（健康评估和扩展建议）。

### 增量数据到达：`--samples ready` {#incremental-data-arrival-samples-ready}

测序中心分批交付数据，队列 fastq 会在数天内逐渐到达。无需等待全部样本，数据到达即分析：

```bash
# Which samples can be processed right now, and what is still missing?
oxo-flow dry-run pipeline.oxoflow
#   Sample readiness: 87/100 complete, 13 waiting
#     ⏳ NA12891 (missing: data/NA12891_R2.fastq.gz), …

# Run only the samples whose entry inputs are complete
oxo-flow run pipeline.oxoflow --samples ready

# … more data arrives …
oxo-flow run pipeline.oxoflow --samples ready
#   Done: 5 succeeded, 87 skipped — the checkpoint skips completed samples
```

样本的所有外部输入都存在即为**就绪**——即工作流自身不生产的每条规则输入（通配符和 `{config.x}` 展开后）。规则 `protected_output` 声明的文件算工作流生产（昂贵次级产物可只声明在那里，下游 `expand_inputs` 使用方在运行中读取）。中间产物绝不检查（生产是 DAG 的事），`optional = true` 规则不阻塞就绪度（输入缺失时执行器跳过）。相对路径基于工作流文件目录（或 `--workdir`）解析——与规则实际运行起点相同。`--workdir` 不同于工作流目录时，运行的[工作目录来源链接](#custom-working-directory)实际会从仓库物化的输入计为存在，因此来源视图可用性与普通 `run` 在该目录链接内容一致（issue #1644）。跳过输入类（ancient、`expand_inputs_baked`、远程、分块、清理、`[[references]]` 输出）、目录目标、含 `..` 的仓库相对目标（不链接——用规范化路径）、工作目录父链不可用，以及工作流仓库内工作目录绝不计为已物化。不属于特定样本的输入单独报告为 `missing_global`，不使个体样本等待。

语义：

- `ready` 是特殊 `--samples` 值，不是新语法：解析为就绪样本名，与 `first:N` 和显式名称取并集。因为保留，字面名为 `ready` 的样本不能按名选择。
- 零就绪样本时 `run` 中止并列出等待样本；`dry-run --samples ready` 则报告整个队列状态并以 0 退出作为 no-op 预览（尚无可运行内容是事实，不是错误）。JSON 文档带空 `plan`、完整 `samples` 块和增量 `nothing_runnable: true` 标记——绝非通配符展开失败。
- `[[pairs]]` 工作流仅当**实验和对照**输入都完整时保留配对；否则带说明跳过。不属于特定样本的缺失文件（共享参考）报告为工作流级输入。
- `dry-run --json` 的 `samples` 块也提供 JSON 报告；`--samples ready` 在 `test --run` 也可用。

---

## 后台运行（`--background`） {#background-runs-background}

`run --background`（及 `resume --background`；`--detach` 是别名）将执行分离到后台进程并立即返回 shell：

```bash
# Foreground prints one line and exits 0; the run continues in the background
oxo-flow run pipeline.oxoflow --background
#   started in background (pid 48291) · log: .oxo-flow/logs/oxo-flow.log ·
#   monitor: oxo-flow status .oxo-flow/checkpoint.json ·
#   wait: oxo-flow wait --workdir /data/run --checkpoint …/checkpoint.json ·
#   stop: kill 48291

# Detach a resumed run the same way
oxo-flow resume .oxo-flow/checkpoint.json --background

# Block from a script until the detached run finishes:
oxo-flow wait --workdir /data/run            # exit 0 ok, 1 failed, 3 timeout
```

机制：

- 前台进程启动**分离子进程**，重新运行移除 detach 标志（`--background` / `--detach`）的同一命令——其他每个 flag（`-j`、`--profile`、`--samples`、`--rerun`、`--log-file`、`--checkpoint` 等）原样传递，因此后台运行与前台完全一致：检查点、工作目录锁、报告快照和恢复语义不变。
- 子进程 stdout/stderr 重定向到运行日志（提供 `--log-file` 则用它，否则工作目录下 `.oxo-flow/logs/oxo-flow.log`）。此模式有意跳过追踪 tee——重定向已捕获全部，第二写入器会重复每行。
- 运行日志同时归档结构化追踪流和用户进度叙述（`Running:` / `✓` / `Done:`），并为每执行事件写一行 JSON（`workflow_started`、`rule_started`、`rule_completed`、`rule_failed`、`workflow_completed`）——整个运行可由单文件重放。失败规则发出 `"event":"rule_failed"`（紧凑 serde_json，`:` 后无空格），携带 `rule`、`exit_code`、`signal`、`retries`、`duration_ms`，因此 `grep -c 'rule_failed' run.launch.log` 无需解析人类 `✗` 叙述即可计失败；OOM 后的 `"signal":9` 是区分内存受限环境与工具 bug 的铁证。`duration_ms` 包含所有尝试及重试延迟，不仅是最后一次。暂存失败（环境设置、安全检查）不启动进程，因此表现为 `"event":"rule_completed"`、`"status":"failed"`，无退出码/信号。
- 运行在途时子进程 PID 写入工作目录 `.oxo-flow/background.pid`（汇总也显示），子进程退出时移除——包括信号终止路径，因此已结束运行绝不会残留陈旧 PID。
- 运行自身终止结果写入 `<checkpoint>.status`（检查点旁；取得工作目录锁后 `running`，随后 `succeeded`/`failed` 带错误文本）。逐检查点放置避免同工作目录变体运行互相别名。[`oxo-flow wait`](wait.md) 用它区分预检拒绝与先前干净检查点。
- 子进程有独立进程组，因此终端关闭和 shell Ctrl-C 后仍存活，直到完成或被杀。
- 子进程启动后前台退出 **0**，不等待。启动失败（如另一运行已持有工作目录锁）则前台非零退出并说明原因。

接受 `--background` 的命令：

- `run` 和 `resume`——仅有两种长生命周期、绑定终端的命令。集群运行通过 `run --profile <name>`，因此同样分离：`run --profile slurm --background` 在后台进程内完成集群作业提交和轮询。
- `dry-run` 有意不支持：预览快且只读——保持前台。
- 其他命令（`pull`、`test`、`export`、`ai` 等）要么快要么一次性；在后台运行前执行并保持前台。

监控后台运行与前台完全相同：轮询 `oxo-flow status .oxo-flow/checkpoint.json`（或 `status --timing`）、读运行日志、检查 `.oxo-flow/reports/` 报告快照。脚本监管用 [`oxo-flow wait`](wait.md) 阻塞至运行结束并返回结构化退出状态（0 成功、1 失败/未完成、3 超时、4 未找到运行）——替代轮询输出文件 shell 循环的原生方案。用 `kill <pid>`（Unix）或 `taskkill /PID <pid>` 停止；PID 在汇总行及运行在途时的 `.oxo-flow/background.pid` 中。

注意事项：

- 全局 `--json` 与 `--background` **互斥**：前台只启动子进程，没有运行汇总可输出。需要机器可读汇总时去掉 `--json` 或前台运行。
- Bundle 运行需要显式 `--workdir`（bundle 解压目录每进程创建，前台无法预测）和 `--yes`——分离子进程无法提示。`--workdir` 也是 bundle 发现回退查询位置：`sample_pattern`/`pairs_pattern` 在解压目录无匹配时会针对工作目录重试。
- detach 标志是启动器 flag，不是工作流设置：子进程重新解析剩余 argv，因此整个命令行仍适用 flag 顺序规则（命令标志在 `KEY=VALUE` 覆盖前）。

---

## 检查点与恢复 {#checkpointing-and-resuming}

oxo-flow 在每条规则完成后自动将执行状态持久化到**检查点文件**，从而支持：

1.  **恢复失败运行**：作业失败或中断时，再次运行 `oxo-flow run`。引擎跳过所有标记 `completed` 的规则，从首个 pending 任务恢复。
2.  **状态检查**：用 [`oxo-flow status`](./status.md) 从检查点查看运行进度。

最新执行状态非终止的规则——`rule_runs` 记录为 **`running`**/`pending`，或本地 `SIGKILL` 留下的持久化启动时 **`running`** 集合（完全没有执行记录）——绝不通过新鲜度门禁：重启时引擎重跑，而非信任部分输出，因此被杀作业半成品不会被当作完成。加载将陈旧 `running` 标记清除为持久中断标记；中断规则及其已完成下游闭包失效并强制重执行，规则达到终止判定时清除标记。已移除工作流或被 `when` 跳过规则（以及来源感知计划实际剪除的依赖——硬输入文件已存在的依赖不剪除，仍是会与已完成下游重执行的中断种子）的陈旧标记会清除瞬态运行状态（`status` 不显示幽灵运行规则），同时保留持久 `rerun_required` 否决——规则再次符合条件时（门禁重新启用、规则重新添加），部分输出仍重执行，绝不信任为最新。其非终止 `rule_runs` 记录改写为终止 `skipped` 并注明原因，同时保留历史。`--samples` 试点/子集运行期间完全跳过移除规则剪除（包括真正从工作流移除的规则），因此配置实例不会丢失中断标记；后续完整运行剪除真正移除规则并重执行未选实例。完全无检查点条目规则保持历史新鲜度语义——仍仅由输出存在性决定。`status` 报告运行中或中断规则（见 [status](status.md#running-and-interrupted-rules)）。

每条成功规则还记录声明输出清单，`resume` 默认验证——完成后产物被截断或重写的已完成规则会与已完成下游一起重执行，而非报告最新（`run --verify-outputs` 对普通运行应用相同检查）。见[输出清单与严格 resume 验证](#output-manifests-and-strict-resume-verification)。

### 检查点写入协议（防抖保存） {#checkpoint-write-protocol-debounced-saves}

引擎将整个检查点状态序列化为紧凑 JSON，并通过单一有序写入器持久化：保存先在检查点互斥锁下暂存快照，再在锁**外**写入 + fsync + 重命名，因此规则记账绝不排在另一次保存的磁盘 I/O 后（issue #1520 OPT-03）。该设计固定两个属性：

- 持久文件绝不倒退。保存携带按变更顺序发出的序号；若严格更新的持久快照已包含其状态则跳过，每次保存返回 `Ok` 意味着调用方变更已落盘。旧式美化打印检查点加载不变——紧凑形态仅是写入格式变化。
- 保存批处理，而非每规则写两次全状态。规则完成记录（成功、失败和每种跳过）先入内存；**一次**持久写入将它们与下一调度批次的在途标记一起覆盖，就在该批次任何子进程启动前。没有派发时，积累 16 条未记录完成或经过 250 ms 即触发一次防抖 flush，先到先触发——运行最终结算（包括快速中止路径）总在报告前 flush 剩余。该界限是 flush *资格*而非墙钟交付：flush 条件每调度循环轮次评估，空闲循环最早唤醒约为 30 秒 watchdog tick——缓冲终止记录最多等到下一轮（或结算），绝不会静默越过运行结束。

由此产生的崩溃契约（文档化 kill 窗口行为）：规则终止转换与持久化写入之间发生 `kill`，检查点仍显示 running，因此下次运行重执行——绝不信任输出（加载将陈旧 running 转为持久中断标记，中断规则及已完成下游失效并重跑）。同一次写入在依赖子进程启动**前**同时覆盖生产者终止记录和依赖在途标记，因此依赖绝不能在检查点尚未证明生产者完成时派发；写入失败则派发失败关闭，不会在无法记录子进程的检查点下启动子进程（警告会恰好掩盖 #685/#1083 关闭的崩溃诚实漏洞）。因此 `SIGKILL` 最多损失记录仍在途的规则重执行，绝不会静默复用未验证输出。

一个有意付出的可诊断性取舍：因为子进程退出时即释放 `-j` running-count 槽（在运行后记账前），子进程成功但随后记账挂起（死 NFS 挂载上 stat 阻塞、清单哈希卡住）的规则不再进入 watchdog running 集合——OPT-03 前 watchdog 每 30 秒叙述并最终重新排队，而子进程已成功意味着杀死已完成规则并整体重跑。现在挂起使运行停驻到外层 watchdog/死锁边界；卡住的记账规则在 `status`/运行日志可见，重新排队回归是代价。

读回检查点先检查文件状态并限制大小（`OXO_FLOW_CHECKPOINT_MAX_BYTES`，默认 64 MiB）：存在但非普通文件——FIFO、socket、设备，打开无写入者 FIFO 会永久阻塞——不打开直接拒绝；普通文件超限则注明大小和上限后拒绝，而非整体缓冲后才解析失败。检查点缺失保持历史行为。每个检查点读取器共享门禁：`run`/`resume` 重放、`status`、`wait`、`report`、`repair` 和 Web 运行监控端点。尾部移入逐运行伴随文件前（issue #1520 OPT-02）默认为 256 MiB——仍携带完整内联尾部的**旧**检查点可能超过 64 MiB，读取需调高 `OXO_FLOW_CHECKPOINT_MAX_BYTES`。

**集群**运行检查点还携带每个接受调度作业 ID 和运行配置/后端，因此 `oxo-flow resume` 不会盲目重跑作业可能仍活跃的规则：通过记录配置重新附着，等待记录作业结算，接纳已验证终止成功，仅重跑已证明失败——或使用 `--abandon-jobs` 先取消记录作业。无可用配置时失败关闭并列出作业。普通 `oxo-flow run` 不核对；集群运行崩溃或中断后用 [`resume`](resume.md#cluster-runs-re-attach-or-abandon)。

### 变体检查点（`--checkpoint`） {#variant-checkpoints-checkpoint}

默认检查点**按工作目录**（`<workdir>/.oxo-flow/checkpoint.json`），因此同目录 `pipeline.smoke.oxoflow` 与 `pipeline.oxoflow` 共享文件。引擎检测工作流身份不匹配并忽略其他工作流完成/失败记录——正确，但变体运行随后无法静默复用。每变体传一个检查点使其成为一等公民：

```bash
oxo-flow run pipeline.smoke.oxoflow --checkpoint .oxo-flow/smoke.checkpoint.json
oxo-flow resume .oxo-flow/smoke.checkpoint.json   # resume the smoke variant
oxo-flow status .oxo-flow/smoke.checkpoint.json   # inspect it
```

显式路径在加载**和**保存时均优先于工作目录默认值。相对路径与其他 `--checkpoint` 类参数一样基于进程工作目录解析。

### 元数据目录 {#metadata-directory}

默认检查点保存在工作流文件同目录隐藏 `.oxo-flow/` 中。

- **文件名**：`checkpoint.json`（无论工作流名为何，名称固定）

### 检查点中的规则运行记录 {#rule-run-records-in-the-checkpoint}

每条执行规则在 `checkpoint.json` 有 `rule_runs` 条目，包含展开命令、进程退出码、有界 stdout/stderr 尾部、解析后的报告标题，以及（自取消语义变更起）终止 **`status`**（`"failed"`、`"cancelled"`、`"timed_out"` 等）、未运行完成的 **`skip_reason`** 和进程因此信号终止时的 **`signal`**。三个较新字段（`status`、`skip_reason`、`signal`）可选，旧引擎检查点缺失——使用方必须像以前一样推断旧记录（在 `failed_rules` 中即失败）。条目还持久化执行 **`started_at`** 和 **`finished_at`** 时间戳，使状态使用方可同时报告节点开始和耗时，完成与失败规则均如此（见 Web API [Run Status](../reference/web-api.md#run-status)）；旧检查点和执行未启动规则均缺失。

时间戳语义：执行尝试提交时引擎标记 **`enqueued_at`**，规则取得资源后才标记 **`started_at`**——即实际执行开始。两者之差是规则在资源池等待时间（与集群驱动器 `queue_wait_secs` 相同拆分），所有耗时报告（`duration_ms`、报告 Benchmarks `Wall Time` 列、`benchmarks.wall_time_secs`）从 `started_at` 测量，因此资源繁忙导致等待不会膨胀报告运行时间。检查点在 `rule_runs` 条目自身持久化这些时间戳（并通过 `benchmarks.wall_time_secs` 保存结果耗时），集群运行另在 `jobs/<rule>/status.json` 逐作业持久化 `queue_wait_secs`（见[已完成作业记录内容](#what-a-finished-job-records)）。`enqueued_at` 仍仅在内存。

尾部位于两处（issue #1520 OPT-02）：

- **检查点内联摘录**——每流最多 **2 KiB**（前 1 KiB + 后 1 KiB，以相同 `…` 连接），存于 `rule_runs[*].stdout_tail`/`stderr_tail`。`status`、Web 监控和 AI 诊断读取它：足以分类失败，而不会让噪声工具膨胀后续每次检查点重写（旧式每规则 64 KiB 尾部使 100 规则噪声检查点膨胀 54 倍）。用 `OXO_FLOW_TAIL_EXCERPT_BYTES` 调整（字节；`0` 完全不记录内联摘录——仅伴随文件；无效值警告并回退默认）。
- **逐运行伴随文件尾部**——完整有界尾部（默认每流最多 **64 KiB**，即旧内联契约）在每个终止尝试时写一次到检查点旁 `.oxo-flow/rule-logs/<instance>.{stdout,stderr}.tail`，由 `rule_runs` 记录引用（`*_tail_sidecar` 路径 + 精确字节长度）。实例名文件系统百分号编码（`:` → `%3A`），因此 `trim:fastq` 与 `trim_fastq` 绝不会共享文件。输出可放入摘录的安静规则完全不写伴随文件。伴随文件写入先暂存但**不 fsync**，尽力而为：写失败仅无伴随文件，内联摘录仍可用——诊断绝不使规则失败。伴随文件字节受 2 × 规则数 × `OXO_FLOW_OUTPUT_TAIL_BYTES` 限制，随运行工作目录消亡。

`OXO_FLOW_OUTPUT_TAIL_BYTES` 仍是完整尾部（伴随文件）上限（字节；无效或零警告并回退默认），例如错误繁多工具用 `OXO_FLOW_OUTPUT_TAIL_BYTES=10485760`（10 MiB）。设置超过 1 MiB 下限时 RAM 捕获窗口同步扩大——每运行作业约需 2 × (1 MiB + tail) RAM。尾部按字节限制，多字节 UTF-8 截断落在最近字符边界（向下取整）。

读取器通过先查文件状态门禁解析完整尾部：伴随文件缺失、非普通（FIFO/socket/设备）、截断或超大均报告为**未知**——内联摘录仍渲染并附明确“unavailable”说明——绝不作为空成功。OPT-02 前检查点完整尾部内联且无伴随文件引用，按原样可读。

#### 声明 `log` 文件与捕获尾部 {#declared-log-files-vs-captured-tails}

规则声明的 `log` 路径与捕获相互独立：引擎创建日志父目录，但文件仅在规则 shell 重定向（`2> {log}`）且工具写 stderr 时才有内容。许多生信工具改为自行记录位置（如自己管理的 `logs/<date>.txt`），使声明日志为空——**声明日志为空绝不代表未捕获诊断**；上述尾部无论如何都会持久化在 `rule_runs`。规则成功、声明日志为空（0 字节文件或空目录）、且两个捕获尾部均空时，运行发一条 Info 提示工具可能自行在别处记录；三处任一有输出的安静工具保持沉默。

### 检查点中的工作流版本 {#workflow-version-in-the-checkpoint}

工作流位于 git 仓库时，oxo-flow 在运行启动时将仓库 **HEAD 提交 SHA** 记录到检查点（`workflow_git_sha`）。因此每组结果都可追溯到精确工作流版本：`oxo-flow provenance verify` 打印 SHA，报告快照通过内嵌检查点保留它。

引擎还记录**运行启动时读取的顶层工作流文件内容摘要**（`workflow_content_hash`，文件 `sha256:<hex>`）及工作流是否有**未提交变更**（`workflow_git_dirty`）。`[[include]]` 工作流摘要仅覆盖顶层文件——完整身份是该文件加单独记录的 include 解析（`include_resolutions`、每 include checkout SHA）。单靠 HEAD SHA 无法区分同一未提交文件的两次运行——树脏时内容哈希是实际执行字节的权威记录，每次编辑都变化。运行日志头（`.oxo-flow/logs/oxo-flow.log`）携带三者。

同一文件以**不同 `--arg KEY=VALUE` 覆盖**调用的两次运行共享原始摘要（哈希字节而非解析工作流），因此检查点另记录**考虑覆盖的指纹**（`workflow_resolved_hash`）：原始摘要加引擎解析配置快照（与配置变更失效相同、顺序无关映射——覆盖后、配置后、展开后；排除引擎注入键；敏感值存摘要）的 `sha256:<hex>`。同文件覆盖驱动运行绝不会冲突。它是运行间身份标签，不是重新推导声明：`provenance verify` 重新检查原始内容摘要（工作流被编辑即验证失败），而复现指纹需要完整调用上下文。完整模型见[工作流版本控制](../reference/versioning.md)。

查找为尽力而为——git 仓库外运行仅省略 SHA 和脏字段，绝不使运行失败。运行前提交工作流可获得完整版本审计。完整模型见[工作流版本控制](../reference/versioning.md)。

### 检查点中的 include 解析 {#include-resolutions-in-the-checkpoint}

每个固定 git 仓库（`repo` + `ref`）的 `[[include]]` 在检查点记录解析时 checkout **解析到的精确提交 SHA**（`include_resolutions`，键 `repo@ref path` → SHA）。分支和标签每次激活都重新获取——仅工作流文件无法证明过去运行实际使用哪些模块内容——因此该逐 include SHA 是 run/resume 对证明模块未漂移所需证据。无仓库 include 工作流字段缺失，记录尽力而为（checkout 不可读时警告并不记录，绝不使运行失败）。运行报告 Provenance 部分逐 include 列一行。完整模型见[工作流版本控制](../reference/versioning.md)。

### 检查点中的环境锁身份 {#environment-lock-identity-in-the-checkpoint}

每次运行在检查点记录逐规则**环境锁身份**（`env_lock_identity`，以规则名为键）。它是自描述 `"<kind>|<value>"` 字符串，可跨主机比较：

- 容器后端（`docker`/`singularity`）记录解析镜像**摘要**（`repo@sha256:…`），绝不仅标签；
- 环境后端（`pixi`/`conda`/`mamba`/`venv`）记录对解析规范文件（含同级 `pixi.lock`）的确定性、按键排序 SHA-256 **锁哈希**——跨主机稳定；
- `system` 后端（或无可锁环境规则）记录显式哨兵 `system|unavailable`。

值无法离线解析时（如运行时不做 pull 无法报告容器摘要），记录 `…|unresolved` 而非编造摘要。用 `oxo_flow_core::env_lock::env_lock_is_resolved(value)`——或读 `provenance verify --json` 的 `env_lock_identity` 对象——区分已解析锁与哨兵。无规则需要时字段缺失（旧式跳过约定）。它使跨架构比较可**证明或否定**环境锁相等，而非假定；测量协议见 `docs/superpowers/audits/cross-arch-provenance-2026-11-19.md`（§7a）。

Kubernetes 集群运行另在提交时记录**每个计划规则本应运行的容器镜像**（`cluster_images`，按规则实例为键）：渲染 `image:` 引用、工作流声明 spec，以及仅当提交主机本地 docker 守护进程可离线报告时的摘要。环境无法渲染为镜像的规则记为 `wrapper-fallback`，完全无环境记为 `system`。`provenance verify` 打印映射；绑定范围见[来源证明 → 集群镜像身份](provenance.md#cluster-image-identity)。

### 运行日志 {#run-logs}

每次运行——以及进入相同路径的 `resume`——都在工作目录归档自身日志：

- **`.oxo-flow/logs/oxo-flow.log`** 始终是*最新*运行；新运行将旧日志轮转为 `.oxo-flow/logs/oxo-flow.log.1`、`.2` … 至 `.9`（最旧备份删除）。`--log-file PATH` 覆盖位置；`PATH` 同样轮转。
- 日志头注明产生记录的精确工作流版本：时间戳、oxo-flow 版本、完整命令行、工作流路径、`workflow_name`、`workflow_version`、`git_sha`（运行记录的仓库 HEAD——见[工作流版本控制](../reference/versioning.md)）和工作目录。
- 引擎追踪流（规则开始/完成判定、警告、错误）与 stderr 一起写日志。日志尽力而为：文件无法打开或写入时，运行以仅 stderr 日志继续并警告。Dry-run 仍仅 stderr。

### 报告快照 {#report-snapshots}

每次运行（和恢复）后——除非传 `--no-report-snapshot`——oxo-flow 将最终检查点写为 JSON 报告快照：

- `.oxo-flow/reports/report-<UTC timestamp>.json`——完整报告数据模型，无需额外报告步骤即留下机器可读报告（两快照同秒时加 `-N`）
- `.oxo-flow/reports/index.json`——`{generated_at, workflow, checkpoint, report}` 条目 JSON 数组，按 `generated_at` 排序；末条最新

快照失败仅为警告——报告故障绝不让运行失败。`oxo-flow report` 无 `-o` 时自动发现报告写入同一 `.oxo-flow/reports/`。

### 配置变更与精确失效 {#config-changes-and-precise-invalidation}

检查点记录有效配置快照和每条完成规则结构指纹。每次运行与当前工作流比较：

- **配置键变化**恰好使引用它的规则**及其 DAG 下游**失效；无关完成规则保留检查点记录。引用方式决定判定：
  - 插值到 `shell`、`script`、输入/输出路径、`envvars` 或 `params` 的键（`{config.<key>}`）始终失效——新值直接烘焙命令或路径。
  - 仅在 **`when` 条件**引用的键，只有新配置下真值实际翻转才失效。门禁保持 true（或 false）的开关——如 `(config.refine_bins || config.run_checkm)` 切换哪项为真——复用完成规则，而非重跑输入命令相同的长链。任一方向翻转门禁仍失效：引擎不重新评估 `when` 即预标记完成规则，因此只有计划期检测能退出现已跳过的生产者或把新激活生产者级联给使用方。
- **规则定义编辑**（shell、脚本、输入、输出、环境等）由逐规则指纹捕获并同样失效。摘要注明变化内容——`rule definition changed: <rule> (<fields>)`，例如 `rule definition changed: one (shell)` 或 `rule definition changed: call (environment: images/a.sif → images/b.sif)`（issue #1719）；细节来自检查点中存储的逐字段摘要，因此升级前写入的检查点只打印裸规则名。本地 singularity 镜像（`singularity = "images/tools.sif"`）按解析后的规范路径、大小和 mtime 标识，而非路径文本本身，因此把规则指向同一未改动镜像的另一个链接不会重跑，而原地重建或符号链接改指会——镜像路径变化报告旧 → 新环境摘要，同一路径的原地重建只报告 `environment`。文件型环境规范（pixi 清单、conda/mamba YAML、venv requirements）按**内容**而非仅路径指纹——pixi 还覆盖同级 `pixi.lock`，因为重新固定会改变环境物化包。原地编辑这些文件使引用规则失效。规则 `script =` 文件也按内容指纹：声明路径**和**文件 SHA-256 都是规则身份。原地编辑脚本会重新执行使用它的规则（`fingerprint.script_content` 文档声明的探针在两次运行间编辑脚本并要求规则重跑）；相同编辑使 `lock --check` / `run --locked` 报 `LOCK-008`。声明可为解释器引导（`script = "python scripts/gen.py"`、`bash scripts/x.sh`、`/usr/bin/env python scripts/x.py`），含路径限定或版本后缀解释器名（`/usr/bin/python3`、`python3.11`）：指纹和锁跟随脚本参数而非解释器 token；独立值 flag（包括 Julia、Ruby 选项）被消耗，普通 `R` 的 `--file=FILE`/`-f FILE` 指脚本（不是 `Rscript`，其 `--file FILE` 形式让 `FILE` 作为位置脚本），内联代码和模块形式无脚本文件，共享解释器基名的路径限定首 token（`scripts/R`、`scripts/env`）是裸脚本路径，除非路径看似解释器位置（含 `bin`/`shims` 组件或 `/opt` 路径）。shell 展开 token（`$PWD/…`、`~/…`、`$VAR`、反引号）或无可识别脚本形式（`python -m module`）交给 shell——无内容标签和锁固定（绝不永久 `unresolved` 锁）；shell 引号或转义字面路径按一个词解析并像静态路径一样内容检查（`$`、反引号和 `{...}` 占位符即使在引号内仍动态）。通配符/`{config.*}` 在运行指纹前展开（`expand_wildcards` → 变更检测），因此每个展开逐实例脚本路径**会**内容检查；仅 `validate`/`lint` 所见作者声明和工作流锁无法静态解析通配符。内容标签引入前的检查点缺这些摘要，升级后首次运行会重跑文件型环境规则和可读脚本规则一次（与下文配置跟踪基线相同的安全但昂贵引导）。
- `samples_list` / `samples_<group>` 为引擎注入，绝不触发失效，因此跨运行切换 `--samples` 保持低成本。覆盖从注入键烘焙输入列表的规则（对 `config.samples_list` 做 `expand_inputs`、gather 规则模式）：其规则指纹和输入清单随选择变化，oxo-flow 将该变化视为不失效。此类规则因选择变化跳过时，`run` 打印指明规则的警告——**其输出仍反映上次运行完整样本集**，`--rerun` 是在新选择下重新生成的文档化方式。排除范围窄且已验证：规则其他定义字段必须字节相同，当前输入文件集必须可由注入值以未变内容精确复现——任何真实编辑仍失效。旧二进制检查点缺排除输入的指纹，升级后首次子集运行可能重跑一次（安全默认）。

```bash
# min_quality is interpolated by fastp_trim; only it and its downstream re-run.
# A flag toggled in a when-only rule whose gate stays true re-runs nothing —
# the run reports those rules as reused instead.
oxo-flow run pipeline.oxoflow min_quality=30
```

```console
Config change:
  min_quality: 20 → 30
  when-condition unchanged, reused: bin_classify
  → invalidated 3 (1 directly affected), re-running 3/10 this run, skipping 7
  ⊝ index_reference (already completed)
  Running: fastp_trim
  …
```

`when` 门禁在执行时关闭，规则报告在 **Skipped (when condition false)** 下并带 `⊘`（配置变更复用视图中为 `⊝`）——门禁关闭规则是跳过而非失败（检查点侧显示及带陈旧 `failed_rules` 旧检查点见 [status](status.md#when-gated-off-rules)）。在本地执行器中，对于计划期判定为 false 的条件，`when` 门禁主导阻塞依赖分类：位于被跳过的可选生产者或失败上游下游的 `when`-false 规则按其自身条件跳过，绝不计入 `failed` 或 `blocked`，与 `dry-run` 的 `skip-when-condition` 判定一致。在计划期延迟的运行时读取器条件（对缺失或 pending 文件调用 `reads_count`/`wc_lines`/`file_size`/`regex_extract`/`json_value`）不会判定为 false，不能绕过阻塞分类。在 `run --profile` 上，计划期门禁关闭的规则会从提交中剪除（从集群结果计数中省略而非计为跳过），且阻塞传播先于派发时运行时 `when` 门禁运行，因此失败上游下游的运行时 false 规则可能被记录为阻塞。

变换拆分集（`transform.split.values_from`）变化通过烘焙输入列表检测，因此拆分值变化时分块规则正确重新组合。

**限制**（正确性优先，有意文档化）：

- 改变 `threads`/`memory`（性能参数）**不**使结果失效；规则其他任何变化——包括 shell 注释——都会。
- 配置跟踪引入前的检查点被采纳为一次性基线：升级后首次运行复用全部并记录快照；基线前变化无法检测。门禁感知复用背后的逐规则 `when` 判定同样：判定前检查点在首次变更键运行时使引用 when 的规则失效一次，记录判定后稳定复用。
- 声明 `sensitive` 的配置值在快照中以 SHA-256 摘要存储，绝不明文。
- 同工作目录并发 `oxo-flow run` 由 `.oxo-flow/lock` 排他锁阻止（整个运行持有）。第二次调用清晰失败，而非静默竞争 `checkpoint.json`；第一进程退出时锁自动释放（崩溃亦然）。运行活跃时 `clean` 拒绝删除，除非 `--force`。

### 输入变更与清单失效 {#input-changes-and-manifest-invalidation}

检查点还为每条完成规则记录**输入清单**：完成时输入解析到的文件集，每文件路径、大小、mtime，以及不超过 64 MiB 文件的内容哈希。条目还记录是否**符号链接**及记录目标。每次运行重新解析输入并比较：

- **字面 glob 输入**（`data/*.txt`）检测新增和移除——新匹配文件使规则（及 DAG 下游）重建。
- **目录输入**（如 `input = ["results"]`——解析为目录的路径）递归列出，内部任何新增或变化使规则失效。带 `pattern` 过滤的 `Dir` 输入只跟踪匹配文件。
- **普通文件输入**不超过 64 MiB 时按内容寻址：即使保留 mtime 也检测同大小重写，单纯 `touch` 不再失效。较大文件比较大小和 mtime，堵住普通文件同类陈旧复用漏洞。
- 当前配置下生产者被 `when` 关闭的 **`expand_inputs` 烘焙输入**允许缺失：清单记录现存子集而非报错，因此 no-op 重跑不使规则失效并级联生产者。后续配置变化产生缺失文件时，清单不匹配并使规则失效——翻转仍被捕获。

检测到失效时，运行输出逐文件说明**什么**变化，每行 `path: <old size> @<old mtime> → <new size> @<new mtime>`，附标签：

- `(content <h1> → <h2>)`——内容哈希变化（≤64 MiB 文件哈希）；仅哈希比较捕获同大小同 mtime 重写时单独显示。
- `(TRUNCATED)`——文件缩为 0 B：经符号链接输入路径写入产生的厂商数据事故形态（shell 在命令字节落地前截断目标）。
- `(removed)` / `(added)`——文件从跟踪集消失或出现。
- `[symlink]`——记录侧或当前侧路径经符号链接解析（记录符号链接事实仅显示，本身绝不失效）。

例如（功能验证实例）：

```
  · raw/S1.fq: 22 B @2026-10-27T03:08:41Z → 0 B @2026-10-27T03:08:42Z (content sha256:b29f0d4b37f… → sha256:e3b0c44298f…) (TRUNCATED) [symlink]
```

纯符号链接目标翻转而大小/mtime/哈希不变时完全没有 diff 行（目标事实仅显示）；目标只在下文首次提示出现。

运行还为每个符号链接输入打印一次首次提示——`ℹ input <path> is a symlink → <target>`——跨所有完成规则收集、去重排序，无论是否失效。经符号链接同大小/mtime 重写使清单仍匹配（不重跑），但仍注明路径，因为写符号链接输入会**穿透**到目标——这正是真实流水线不可逆数据丢失背后的危险。提示每次运行一次，不以文件变化为条件。

- **缺失外部源输入在任何工作前快速失败**：DAG 无生产者且具体文件缺失的必需输入在调度前以 `workflow is missing required source input(s) — no rule produces them` 中止，注明每条受影响规则和模式（非零退出）。此前全部完成检查点加已删除原始数据文件可能凭陈旧检查点信用退出 0（“re-running 0 producer rules”）；该静默成功漏洞已关闭。门禁不适用于生成中间文件（有生产者，由下文清单级联管理）、上游生产的目录输入（任一上游生产者写目录下即满足，与 DAG 目录边推断相同；除非上游也声明共享路径，否则使用方自身回写输出不满足，因此新工作目录无需手工建目录）、`[[references]]` 输出（同次运行稍后构建）、可由工作流 `sample_pattern` 目录发现的输入、when 关闭规则、零扇出 scatter 规则或 `optional` 规则。`dry-run` 只读应用相同门禁，以相同措辞拒绝相同计划（非零、`runnable: false`、`blocked` 中 `MISSING_SOURCE`、无运行建议；issue #1646）。`To execute:` 镜像当前调用——包括 `--profile <name>`、`-d <workdir>`、选择标志和非敏感配置覆盖（`--arg` 在尾部位置参数前以保持 `--arg` 优先；敏感覆盖省略）——集群路由配置建议 `oxo-flow run --profile <name>`，不含本地 `-j`（issue #1659）。延迟 `output_pattern` 使用方模板由集群路由 `dry-run --profile` 和 `cluster submit` 按模板名检查；`run --profile` 提交前重新检查每个运行时发现实例。

```console
# a new file appears in data/ after the last run
oxo-flow run pipeline.oxoflow
```

```console
  ↻ input changes invalidated 2 rules: gather, report
  Running: gather
  Running: report
  …
```

失效规则绕过执行器新鲜度门禁，即使输出存在且看似最新也重执行；消费其输出的下游在同次运行重建。

**限制**（正确性优先，有意文档化）：

- 检测为**混合策略**：≤64 MiB 文件内容哈希（`sha256`），保留 mtime 也能检测同大小重写，单纯 `touch` 不失效。较大文件（多 GB 中间文件）保持大小+mtime，类似 make 和 Snakemake 默认：每次运行哈希全部输入需 O(总输入字节)，生信规模不可行。刻意保留 mtime 且同大小的大文件重写无法检测；用 `--rerun` 强制。旧检查点（哈希前条目）继续大小+mtime，而非一次性全部失效。
- **一次运行内产物最多内容读取一次**（issue #1520）：以文件 stat 身份（设备 + inode + 大小 + 纳秒 mtime）为键的逐运行备忘，将生产者清单哈希传给每使用方输入快照、运行后复查和 `--provenance`——无需重读。这是**比早期更弱的运行中保证**：输入自运行前快照以来大小**和**纳秒 mtime 均不变时，规则运行后输入重快照（警告 `an input changed while this rule was running` 的检查）不再重哈希，因此 ≤64 MiB 文件保留两者的重写在该运行内**不检测**——早期每规则后重读全部输入可捕获。这有意不是扩展既有 >64 MiB 大小+mtime 策略（该策略针对跨运行）；仅收窄运行中警告。大小或 mtime 变化仍产生新备忘身份、重新哈希并立即检测。跨运行检测不变：下次运行计算新哈希并重执行规则，陈旧复用绝不会被静默信任。备忘仅存活一次运行——哈希绝不跨运行携带。
- 每输入模式只跟踪一级 glob；花括号展开模式（`*.{txt,log}`）不被清单扫描器展开，因此不跟踪其匹配集（shell 运行时仍展开）。
- 符号链接目录记录为单条目，绝不遍历（避免循环），因此内部变化在符号链接自身元数据层跟踪。符号链接*文件*记录链接特征和词法目标（见首次提示）；比较跟随链接解析内容——重定向到同内容文件保持规则有效，经链接写入像其他内容变化一样失效。
- 成功运行末清理输入的规则（`transform.cleanup = true` 分块使用方）不做清单跟踪：其输入是由上游级联失效管理的引擎中间文件。
- **永久缺失输入的可选规则**（`optional = true` 或 `optional = "any"`）：声明输入因生产者从未实例化而无法解析时（`input_groups` 模式无匹配，或 endedness 过滤分支从未运行），快照跳过该条目并为存在输入记录清单——规则跨运行保持跳过/完成，而非每次调用都级联完整重跑。失效检测同样宽容：DAG 无生产者缺失输入对可选规则按设计缺失，而必需规则缺失输入仍失效（删除原始数据文件必须重跑）。输入快照失败在 stderr 和运行日志报告（`⚠ could not snapshot inputs of rule …`），而非静默丢弃。
- 输入跟踪引入前的检查点将当前文件集采纳为一次性基线（升级后首次运行复用全部）；基线前变化无法检测。

### 样本文件消失（孤立完成记录） {#vanished-sample-files-orphaned-completions}

每次运行从磁盘重新推导 [`sample_pattern`](../reference/workflow-format.md) 发现域。删除样本文件使其实例离开计划，但检查点仍会声称完成且输出留在磁盘。`run` 将发现域持久化在 `sample_pattern_domains`（按声明模式取并集），每次调用与当前扫描比较：样本消失的完成记录被报告，而非静默从计划消失：

```
Warning: 1 instance completed with sample_pattern 'data/{sample}.txt' whose sample file is no longer discovered — the checkpoint still claims it as complete, but it is not in the current plan; recorded outputs are left on disk (never deleted automatically):
  ⚠ count_auto-discovered_b — sample 'b' is gone from the discovery domain (recorded output: res/b.count)
  hint: restore the sample file to re-admit it (a changed input re-executes the rule); if the sample is retired, remove the stale output and completion record
```

输出绝不自动删除。恢复样本文件清除报告；内容变化时上述普通输入清单失效使规则重执行。`--target`/`--from-rule` 子集或 `--samples` 过滤不是孤立——仅完整计划中缺失且磁盘扫描中样本消失的实例被报告。相同报告见于 [`status`](status.md#orphaned-completions) 和 [`dry-run`](dry-run.md#orphaned-sample_pattern-completions)，包括 JSON 形式。

### 输出清单与严格 `resume` 验证 {#output-manifests-and-strict-resume-verification}

每条成功规则还在检查点记录**输出清单**：每个展开声明输出路径及大小，不超过 `OXO_FLOW_MANIFEST_HASH_MAX_BYTES`（默认 64 MiB）的普通文件另含 `sha256`。本地执行器和集群结算钩子都写入，且**不**要求 `--provenance`——此前默认仅在显式选择时记录输出摘要，且绝不记录 >64 MiB 文件，因此普通 run → 中断 → resume 可能复用截断产物。

该清单哈希也是产物每次运行唯一一次内容读取：生产者清单填充逐运行备忘（大小 + 纳秒 mtime 身份为键），使使用方输入快照、运行后复查和同次 `--provenance` 复用摘要而非重读（issue #1520；保证及唯一文档化例外见[输入变更与清单失效](#input-changes-and-manifest-invalidation)）。哈希绝不跨运行边界，`--provenance` 哈希不再持有检查点写锁——规则完成记录预计算摘要，而非暂停等待单规则输出哈希。

`oxo-flow run` 本身保持历史大小+mtime 新鲜度门禁。`run --verify-outputs` 让普通运行（如重试包装）采用相同严格检查，[`resume`](resume.md#output-verification-strict-by-default) 默认应用：完成规则只有清单验证通过（每声明输出存在、大小匹配、内容哈希匹配）才复用。失败时带指明规则、路径和原因的警告，重执行规则**及其已完成下游**——自身输出完好但由受损产物构建的依赖绝不能保持跳过。`dry-run --verify-outputs` 只读预览，在 `output_verification` 下报告相同失败证据和限定预览执行集的完成重跑闭包（见 [`dry-run`](dry-run.md#strict-output-verification-preview)）。恢复前需知后果：

- **旧检查点**（无输出清单）下次 `resume` 时完成规则重跑一次；新完成记录清单。
- **超过哈希上限**的输出仅记大小，视为未验证并重跑。`--provenance` 不放宽：其 `checksums` 是独立审计记录，清单仍无 `sha256`。为大 BAM/CRAM/VCF 调高 `OXO_FLOW_MANIFEST_HASH_MAX_BYTES`（哈希成本随比例增加），或传 `resume --trust-mtime`。
- **非普通输出**（目录）无法内容哈希，严格默认下视为未验证。
- `--trust-mtime` 为整个恢复（及集群接纳）恢复历史大小+mtime 判定。

超上限输出同大小损坏只有提高上限后才能检测。清单是复用/验证记录，不是可复现保证：它证明磁盘文件与引擎记录一致，不证明计算科学正确。它也独立于 `provenance verify`/`attest`（后者审计 `--provenance` 的 `checksums`）——清单存在目的是门禁复用。

### 内容感知截断（`[engine] content_aware_cutoff`） {#content-aware-cutoff-engine-content_aware_cutoff}

设置 `[engine] content_aware_cutoff = true`（默认 `false`，仅本地 `run`）后，仅因上游规则重新运行才要运行的下游规则，在引擎能证明没有任何变化时作为最新跳过（`inputs unchanged, outputs up-to-date`）：每个输入和输出都有仍然匹配的记录内容哈希，输入文件集未变，且规则指纹未变。钩子不运行，已记录的基准保留，且该跳过与其他“已是最新”跳过一样记录（因此资源台账绝不将其计为已执行）。无法证明的一律照常运行——超过哈希上限的输入或输出、无哈希或旧版清单、被中断或被 `--verify-outputs` 失效的规则及其已完成下游、因自身定义、配置、`when` 结果或 `--from-rule` 而必须运行的规则，以及 `temporary`/`checkpoint`/`output_pattern`/分块规则。`--rerun` 绕过截断，提交到集群的运行（`run --profile`）忽略该键。`dry-run` 只标注可能的跳过（`may be skipped if the output of X stays the same`；JSON `may_skip_if_unchanged`）。参见[内容感知截断](../reference/dag-engine.md#content-aware-cutoff)。

### 临时规则（`temporary = true`） {#temporary-rules-temporary-true}

流水线中间文件通常是运行中最大文件（逐样本 BAM、未排序比对），在所有下游消费后常无用。标记 `temporary = true` 的规则在**完全成功**运行后——所有依赖完成后——删除输出，并在检查点记录**墓碑**：

```toml
[[rules]]
name = "align"
output = ["aligned/{sample}.bam"]
temporary = true
```

这是检查点感知而非盲删：

- 普通重跑像其他完成规则一样**跳过**——不会仅因输出缺失而重新生成。
- 依赖实际再次需要输出时（自身输出删除、输入变化或配置变化），生产者**先重新生成**（惰性级联向上），再运行依赖——顺序与原运行相同。
- 失败运行保留输出（仅无失败时删除），调试损坏运行无需重新获取中间文件。
- 叶规则（无依赖）保留输出——没有下游工作需要它们。
- 存在 `[engine]` 部分时删除受**磁盘门控**：仅运行结束工作目录可用空间低于 `reclaim_free_disk` 时触发。磁盘充裕则保留——下次运行跳过完成生产者而非重新物化——并打印一行说明：

```console
  ℹ free space 39876544MB ≥ reclaim_free_disk 5120000MB — temporary outputs kept (disk pressure alone triggers re-materialization; remove the [engine] thresholds to always prune)
```

  无法测量可用空间时（非 Unix 平台），出于谨慎保留输出。无 `[engine]` 阈值的工作流保持历史无条件删除。

```console
  ↻ temporary outputs needed again — re-running 1 producer rule: trim_S1
  …
  ⊘ temporary outputs deleted for 'trim_S1' (1 file, regenerated on demand)
```

Dry-run 精确预测墓碑规则何时重建（`[rerun: upstream of X]`）——见[检查点感知重跑预览](./dry-run.md#checkpoint-aware-rerun-preview)。

### 磁盘压力监控（`[engine]`） {#disk-pressure-monitoring-engine}

大型流水线会在运行中填满磁盘。工作流声明 `[engine]` 后，引擎在启动、每个调度轮次以及工作停驻期间每 60 秒测量工作目录可用空间：

```toml
[engine]
min_free_disk = "50G"        # floor — entering Hold below it
reclaim_free_disk = "100G"   # optional reclaim trigger; defaults to min_free_disk
```

响应阶梯：

每次完全成功运行，删除 `temporary = true` 输出的结束清扫还发一条结构化 `{"event":"end_of_run_sweep","duration_ms":…,"discovery_ms":…,"candidates":…,"tombstones":…}` 日志（issue #1520 OPT-10）——`duration_ms` 为含使用方索引构建的整个阶段，`discovery_ms` 为逐候选发现占比（索引构建 pass 仅计入 `duration_ms`），`candidates`/`tombstones` 为工作计数。监控可直接读取清扫成本，无需从运行耗时推断。

- **回收**（`min ≤ free < reclaim`）：完成规则临时输出在运行中墓碑化并解除链接——与 `temporary = true` 清理相同检查点感知回收，但发生在*运行仍在进行时*。仅当所有依赖完成**且**其自身输出仍存在（输出缺失的依赖会重跑并需要输入）。叙述行为 `⊘ reclaimed temporary outputs of '<rule>' …`。同一阈值门控 `temporary = true` 输出成功路径删除（见[临时规则](#temporary-rules-temporary-true)）——运行结束磁盘充裕时保留而非剪除。
- **保持**（`free < min`）： withholding 新规则派发；在途规则继续。无在途且无可回收内容时运行停驻，每 60 秒重测。每个停驻轮次还发出结构化 `{"event":"dispatch_held","reason":"disk_pressure","free_mb":…,"threshold_mb":…,"in_flight":…}` 日志（有在途时保持启用也发，每次测量 tick 一次心跳）——面向 `--json` 的监控可区分“等待磁盘”与运行卡死。
- **中止**（保持约 2 个停驻轮次 ≈ 2 分钟）：运行保存检查点并失败。手动释放空间（删除中间文件或 [`oxo-flow clean`](./clean.md)），再 [`oxo-flow resume`](#checkpointing-and-resuming)——或调低 `min_free_disk`。

`dry-run` 在投入计算前打印相同可行性预检（`workdir starts below …` / `min_free_disk exceeds the volume's total capacity …`），只警告不改退出码。见 [`dry-run`](dry-run.md#disk-feasibility-preflight)。

受保护输出（`protected_output`）绝不回收，最终（叶）规则输出始终保留。完整字段表和边界情况见[工作流格式参考 `[engine]`](../reference/workflow-format.md#engine-runtime-disk-pressure-guard)。

调优参数（未设置、无效或 `0` 均回退默认，因此拼写错误绝不会禁用中止）：

- `OXO_FLOW_DISK_TICK_SECS`——停驻期间测量间隔秒数（默认 60）。
- `OXO_FLOW_DISK_HOLD_ROUNDS`——保持中中止前宽限停驻轮次（默认 2）。

已知边界：

- 扇出生产者（带逐实例值的 `output_pattern` 规则）的*运行中*回收仅在完整实例归因时触发：`checkpoint.output_pattern_domains` 记录实例组合展开为具体路径，每个组合必须可解析且每个使用方（结构检测——模式生产者不注册 DAG 边）完成后才删除。任一组合无法归因时整条规则跳过并每规则警告一次——不写部分墓碑。运行后清扫仍覆盖它们（见下文）。
- 可用空间在工作目录文件系统测量，为卷级（statvfs）：阈值适用于整个卷，不是配额。
- 仅当规则不清理 scratch 重型工具时才让其避开被测卷；规则声明输出始终被阶梯计入。

### 规则执行环境 {#rule-execution-environment}

规则 shell、`pre_exec` 钩子、规则级 `on_success`/`on_failure` 和工作流级 `on_complete`/`on_error` 在**清空环境**下运行：子进程从空环境加固定允许列表启动，绝不继承引擎环境。允许列表为规则自身声明 `envvars`（最后应用，因此优先）、`PATH`、`HOME`、`LANG`、每个 `LC_*`，以及 `[engine] tmp_dir` / `OXO_FLOW_TMPDIR` 的 `TMPDIR`/`TMP`/`TEMP`。这防止未声明环境的规则从自身进程环境读取引擎 API 密钥和云凭据。

确实需要环境变量的工作流可按调用选择性放回：

```bash
OXO_FLOW_ENV_PASSTHROUGH=SLURM_JOB_ID,USER oxo-flow run workflow.oxoflow
```

值为逗号分隔名称列表（去首尾空白；忽略空项）；仅重新接纳列出名称，其余保持隐藏。使用环境变量而非 `[engine]` 键是因为需求依赖主机/调用（某集群有而另一集群没有），与 `OXO_FLOW_TMPDIR` 类似。

引擎工具命令（conda/pixi/venv 环境设置、拆除和 `env_verify`）走不同代码路径并保留环境，使工具发现和代理设置仍可用。

两个 CLI 侧 shell 启动也使用相同允许列表策略，因此同样读不到操作者 secret：

- **参考构建 shell**（`[[references]] build`，含 bash 优先/sh 回退）——环境为 `docker`/`singularity` 类型的参考获得与容器规则相同的容器守护进程准入。
- **`oxo-flow batch` 语法糖 shell**（`sh -c <template>`）——无 `[engine]`，临时路由仅来自 `OXO_FLOW_TMPDIR`。

#### 本地容器规则（docker/singularity） {#local-container-rules-dockersingularity}

容器规则从清空 shell 内运行 `docker run` / `apptainer exec`，否则操作者依赖的守护进程和缓存配置不可见。因此环境类型为 `docker` 或 `singularity` 的规则在变量设置时自动重新接纳：

- Docker CLI：`DOCKER_HOST`、`DOCKER_CONFIG`、`DOCKER_CERT_PATH`、`DOCKER_TLS_VERIFY`、`DOCKER_BUILDKIT`
- Apptainer/Singularity：`APPTAINER_CACHEDIR`、`SINGULARITY_CACHEDIR`、`APPTAINER_BIND`、`SINGULARITY_BIND`、`APPTAINER_TMPDIR`、`SINGULARITY_TMPDIR`、`APPTAINER_LOCALCACHEDIR`、`SINGULARITY_LOCALCACHEDIR`

列表为精确名称（绝非 `DOCKER_*`/`APPTAINER_*` 前缀，避免意外接纳未知凭据变量），仅适用于容器规则——裸非容器路径允许列表不变。声明 `envvars` 仍优先于环境副本。容器命令需要的其他变量——代理、私有 registry token、站点变量——必须声明在规则 `envvars` 或列入 `OXO_FLOW_ENV_PASSTHROUGH`。未接入 `podman` 后端，因此不接纳 `PODMAN_*`。

#### HPC 集群提交 {#hpc-cluster-submissions}

`oxo-flow cluster submit` 为 SLURM、PBS/Torque、SGE、LSF 生成脚本应用相同允许列表。调度器默认将提交 shell 环境转发每作业——SLURM `--export=ALL`、PBS/SGE `-V`、LSF `-env`——这会把提交主机凭据交给节点上每规则。因此生成脚本用显式 `env -i` 前缀包装规则命令和数组派发行，仅接纳允许名称、操作者 `OXO_FLOW_ENV_PASSTHROUGH` 列表，以及本地容器运行规则的 `CONTAINER_DAEMON_ENV_VARS` 精确名称（与本地执行器相同准入），使集群规则看到的隔离环境与本地一致。逐规则声明 `envvars` 由命令自行重新导出，不受影响。

这放在脚本正文而非提交 flag，因为 SLURM 拒绝 `--export=NONE` 与显式列表组合，其他调度器拼写不同（`-V`/`-v`/`-env`）；一个正文机制以单一共享实现覆盖四个 HPC 后端。两点注意：

- 配置的 `[engine]` shell 前导位于包装命令内（与本地相同路径），因此在隔离 `bash -c` *内部*执行，看到与规则正文相同允许环境。
- 远程派发路径（Kubernetes、AWS Batch、GCP Batch）完全不转发提交主机环境：云作业环境为镜像自身 `ENV`、声明 `envvars` 和 `OXO_FLOW_SENSITIVE_<n>` secret 引用——绝非操作者环境（由云派发边界测试逐后端固定）。未来若增加环境转发，必须通过相同策略重新接纳声明变量，而非透传环境。本地执行的 `docker`/`singularity` 规则仍在允许列表下运行（CLI 包装器在规则 shell 内）——窄范围守护进程准入见[本地容器规则](#local-container-rules-dockersingularity)。

### 受保护数据树（`protected_data_trees`） {#protected-data-trees-protected_data_trees}

厂商交付输入（测序仪投放、参考包）不能在流水线运行期间静默变化。声明

```toml
[engine]
protected_data_trees = ["raw/", "reference/"]
```

使引擎将这些工作目录相对树视为受保护：

- **首次观察**（键出现后首次运行/计划/dry-run）在检查点记录基线清单——逐文件大小 + mtime，≤64 MiB 文件加 sha256。
- **之后每次计划/dry-run/run** 将树与基线比较，并打印醒目 `✗ PROTECTED TREE DRIFT detected in N file(s):` 部分，逐行列出变化/移除/新增文件（截断标 `(TRUNCATED)`，内容编辑带旧→新哈希，符号链接变化标 `[symlink]`）。
- **`run` 在漂移时拒绝执行**：

  ```text
  Error: protected data tree drift detected (1 file(s) changed since baseline):
    raw/S1.fq: 4.0 B @2026-10-27 10:00:00 → 0 B @2026-10-27 10:05:00 (TRUNCATED)
  ```

  恢复文件，或传 `--allow-protected-drift` 强行运行（仍打印漂移；基线**不**更新——后续干净运行会再次报告，直到树恢复或删除条目重置检查点基线）。有意变更后重新基线，需删除 `.oxo-flow/checkpoint.json` 的 `protected_tree_baselines` 条目（或检查点文件）——下次调用采纳当前树内容为新基线。
- 尚不存在的树仅在出现后采纳一次——填充树是正常数据到达，不是漂移。
- `dry-run` 只读报告相同部分（绝不持久化基线，也绝不因漂移失败——仅 `run` 门禁）。

这是检测面，不是访问控制：带外写入会在一次调用内发现，而非阻止。与 `--provenance` 校验和结合可在任何规则使用前捕获损坏厂商数据。针对厂商自身 `md5.txt` 伴随文件的一次性整树审计（事后审计、恢复后验证），用 [`oxo-flow verify-data`](verify-data.md)。Web 服务实例同一漂移状态可按运行只读 HTTP 预览：`GET /api/runs/{id}/protected-drift`（见 [Web API 参考](../reference/web-api.md#protected-tree-drift-preview)）——绝不记录基线，因此在 `POST /api/runs` 以 `allow_protected_drift` 覆盖门禁前可安全轮询。

### 强制执行 {#forcing-execution}

绕过检查点并重执行已完成规则，可在运行前用 [`oxo-flow clean`](./clean.md) 删除输出和检查点，或用 `--rerun` 重执行本次运行规则并保留运行外检查点记录。

### 检查点重入（`checkpoint = true`） {#checkpoint-re-entry-checkpoint-true}

检查点规则在运行时发现新值：完成后引擎读取 `checkpoint_manifest`，合并声明样本，并在同次运行执行新建规则实例。检查点记录每次重入（`reentries`），恢复时重放并重建相同计划；使检查点规则失效会撤销其样本直至重跑。清单缺失或无法解析会使检查点规则失败。配置界面见[工作流格式](../reference/workflow-format.md#checkpoint-re-entry)。

## 工作流锁（`--locked`） {#workflow-lock-locked}

`--locked`（或 `[engine] locked = true`）在**任何规则执行前、运行创建输出前**验证工作流 `oxo-flow.lock`，锁缺失（`LOCK-001`）、变化（`LOCK-002`–`LOCK-005`、`LOCK-008`）、未解析（`LOCK-006`）或格式错误（`LOCK-007`）时失败关闭。`[engine] locked = true` 为持久形式；`--locked` 为显式逐调用形式且优先。门禁后任何工作流重写（进程内类型准入修复，或已验证修复重跑）都会重新验证锁，因此补丁字节绝不会在未固定它的锁下执行。

强制始终读取工作流旁 `oxo-flow.lock`，无锁路径覆盖。执行工作流**暂存副本**的运行需将锁一并暂存：`POST /api/runs` 调用者以 `oxo-flow.lock` 为键上传为 `include_files`，远程集群运行运送相同运行工作目录。缺失时 Web/排队/集群运行以 `LOCK-001` 失败关闭（绝非绕过）。

```bash
oxo-flow lock my_pipeline.oxoflow        # generate once, commit the result
oxo-flow run --locked my_pipeline.oxoflow
```

验证内容：

- 工作流文件内容摘要、解析哈希和元数据契约摘要；
- 规范 `[config]` 快照（`--arg` 覆盖和 `--profile` 合并在验证前发生，因此锁下改变配置即漂移——该上下文有意时用相同 `--arg`/`--profile` 重新生成锁）；
- include 图（本地内容摘要、固定模块 SHA）；
- 每选中规则环境身份、声明软件和可静态解析的 `script` 文件内容（正文编辑为 `LOCK-008`；该字段出现前写的锁必须重新生成一次）。

部分执行不是漂移：`--samples`、`--target`、`--module` 和 `when` 剪除运行固定工作流子集。未知绝非匹配：`unresolved` 环境身份即使与相同 `unresolved` 值比较也失败（`LOCK-006`）；`system` 环境记录 `unavailable`，只匹配 `unavailable`。

已验证运行在检查点记录 `lock_digest` 并纳入 `workflow_resolved_hash`。无 `--locked`/`[engine] locked` 时不读锁，运行——包括检查点、来源证明和证明字节——完全不变。

限制：修复循环重写工作流，因此强制锁会拒绝验证重跑（`LOCK-002`、`REPAIR_RERUN_FAILED`），`--locked` 和 `[engine]` 形式均如此；审查修复并在强制下重跑前重新生成锁。`publish` bundle 不含 `oxo-flow.lock`，因此锁强制工作流的 bundle 会失败关闭，除非在解压 bundle 中重新生成锁。见 [`lock`](lock.md)。

## AI 错误恢复（`--ai-recover`） {#ai-error-recovery-ai-recover}

`--ai-recover` 将规则失败转为有界诊断 → 应用 → 验证循环。也覆盖 BioType 类型准入中止：预检门禁在任何规则运行前拒绝工作流（`declared biological type contracts are violated …`）时，走相同循环——诊断、授权补丁，然后**进程内**重新准入，只有补丁工作流通过类型门禁才“清除”（无子进程重跑，因为尚未执行规则）。AI 也可隐式启用：`[ai] enabled = true` 工作流失败时无需 flag 即恢复。写授权来自 `[ai] auto_fix`（见[工作流格式](../reference/workflow-format.md#ai-ai-companion-settings)）；所有模式中模型自身安全判定和完整工作流验证门禁写入，未授权或被拒绝修复绝不触碰文件。

必需规则中止运行且恢复启用时：

1. 诊断失败（`--ai-max-retries` 限制失败诊断调用）并提出修复。
2. 解析后的 `auto_fix` 模式决定是否写入：`always` 自动应用安全修复；`ask` 在交互式终端提示 y/N，无终端时拒绝；`never` 仅报告。生成 TOML 落地前仍须作为完整工作流验证。
3. 应用修复时引擎打印 `REPAIR_APPLIED session_id=<id>`——一行，在 stderr 和运行日志。`REPAIR_*` 前缀是稳定机器可读契约（自动化和 eval 框架逐字解析；绝不彩色或改写）。
4. 引擎随后用更新工作流尝试**一次**验证重跑：对同一检查点子进程执行 `oxo-flow run <workflow> --resume-failed --no-ai-recover`——成功规则保持跳过，失败规则重跑，日志与父进程交错。结果叙述为 `REPAIR_RERUN_SUCCEEDED <detail>`、`REPAIR_RERUN_FAILED <detail>`（含退出码）或 `REPAIR_RERUN_SKIPPED <reason>`（如循环保护或无法解析二进制）。
5. 结果记录在检查点 `repair_record`：`{applied, session_id, rerun_attempted, rerun_succeeded, detail, timestamp}`。写入以加载保留**追加**方式作用于检查点：运行检查点路径已有文件（复用工作目录上次运行账本，包括未执行规则的类型准入中止）时保留所有原字段——仅增加记录；存在但不可读检查点绝不被记录写入覆盖（证据保留给下次拒绝启动门禁）。无该字段旧检查点加载不变，报告 `ai-repair` 部分呈现记录（见 [`report`](report.md)）。

结果语义：重跑完成工作流退出 **0**——运行成功（`✓ repair verified — rerun succeeded`，`--json` 汇总带 `"status": "completed"` 和 `repair` 对象）；重跑失败保持普通失败路径（非零、`REPAIR_RERUN_FAILED`）。

循环构造上有界：每次运行调用最多一次验证重跑，由重跑子进程收到的 `--no-ai-recover` 和内部 `OXO_FLOW_REPAIR_RERUN` 保护变量强制。因此重跑绝不诊断、绝不重写工作流、绝不启动另一重跑——只验证已授权修复。`--no-ai-recover` 也禁用普通调用恢复（包括 `[ai] enabled` 自动检测）。

## 已审查补丁修复（`--apply-patch`） {#reviewed-patch-repair-apply-patch}

`--apply-patch <FILE>` 是修复循环中**与界面无关**的一半。`--ai-recover` 让模型诊断并提出修复，`--apply-patch` 直接提供修复：`FILE` 是完整、已修复 `.oxoflow` 文档（通常由人或 Web UI/编辑器等其他工具生成），CLI 逐字应用。没有 diff/patch 语法——文件**就是**修复后工作流，共享 apply 路径验证并写入它。

必需规则失败且设置 `--apply-patch` 时，引擎：

1. 读取 `FILE` 并解析为完整工作流。文件缺失或无法解析时报告且**不**应用补丁（运行保持正常失败路径）。
2. 通过 AI 修复使用的**相同**内部路径（`apply_fix`）应用：验证当前工作流结构、归档编辑前原件、写 `.bak` 同级文件、原子写新文档。因此 `FILE` 必须保留原工作流所有规则名、include、`[config]` 键和顶层表——会删除结构的补丁拒绝。
3. 叙述 `REPAIR_APPLIED session_id=reviewed-patch`（审查路径使用固定会话标签 `reviewed-patch`）。
4. 运行上述**相同**一次性验证重跑，叙述 `REPAIR_RERUN_SUCCEEDED` / `REPAIR_RERUN_FAILED` / `REPAIR_RERUN_SKIPPED`，并在检查点记录相同 `repair_record`。

因此无论修复来自模型还是审查文件，已验证修复契约相同：一次应用、一次有界重跑、一份 `repair_record`。自动化可在任何位置生成修复，交给 `run --apply-patch`，读回与 AI 恢复相同结果。

### 与 `--ai-recover` 的交互 {#interaction-with-ai-recover}

两标志互斥且**失败关闭**：同时传入是矛盾（审查文件固定修复，`--ai-recover` 让模型选择），`run` 在开始前清晰错误退出，而非猜测谁优先。`--no-ai-recover` 也抑制 `--apply-patch`，验证重跑子进程会收到该标志——因此重跑绝不应用补丁，也绝不启动另一修复循环。`resume` 不接受 `--apply-patch`：审查补丁修复是 `run` 时决策。

## 退出码 {#exit-codes}

| 代码 | 含义 |
|---|---|
| `0` | 成功——运行以零必需规则失败结束 |
| `1` | 验证或解析失败——工作流文件无法读取、解析或验证 |
| `1` | 运行失败——`required` 规则失败，或必需非可选规则因可选上游输入缺失跳过而被直接或传递阻塞。`required = false` 规则失败仍保持退出码 0（其依赖阻塞）；被跳过可选上游阻塞的 `required = false` 依赖也保持尽力而为（退出 0）。普通 `--keep-going` 失败汇总仍非零退出 |
| `130` / `143` / `129` | 中断——SIGINT / SIGTERM / SIGHUP 停止运行。在途规则记录为中断，`--json` 状态 `"failed"`；本地和 `run --profile` 集群均如此，即使所有中断规则都是 `required = false`（中断绝不报告成功） |

验证与运行失败均退出 `1`；区别在 stderr 诊断（解析错误注明工作流文件，运行失败列出失败规则）。需区分的机器使用方使用 [`--json`](#json-output) 读取 `status`。其他命令特定失败退出码见各页——[`report`](report.md#exit-codes) 和 [`test`](test.md#exit-codes)。

---

## 注意事项 {#notes}

- 工作流文件可选；未指定时先找 `main.oxoflow`，再按字母序找 `*.oxoflow`
- 未找到 `.oxoflow` 时错误建议 `oxo-flow init`
- 规则执行前构建并验证 DAG
- 规则按拓扑顺序执行；独立规则可在 `-j` 上限内并行
- 未设 `--keep-going` 时首次失败即停止
- **`--keep-going` 只改变调度，绝不改变判定：** 它让失败后剩余规则继续，但 `required` 规则失败仍非零退出——脚本和 Web UI（按退出码分类）看到真相。仅 `required = false` 失败保持 0。
- **带阻塞依赖的可选规则：** 输入缺失跳过的可选规则（`optional = true` 或 `optional = "any"`）在无必需规则依赖其输出时是成功跳过。若非可选依赖因跳过生产者未写输出而被直接或传递阻塞（包括经 `required = false` 中间规则），`required = true` 依赖使运行失败（非零、`--json` `status: "failed"`、每条阻塞必需规则在 `results.failed` 和 `results.blocked`，失败汇总注明阻塞规则和跳过可选上游）。`required = false` 依赖保持尽力而为且退出 0，但其下游必需规则仍失败。在本地执行器中，自身 `when` 条件在计划期判定为 false 的依赖会在阻塞依赖分类之前被该门禁跳过——它仅计入跳过，绝不会是 `blocked` 或失败，且运行退出码保持 0，与 `dry-run` 的 `skip-when-condition` 一致；在计划期延迟的运行时读取器条件不会判定为 false，仍受阻塞分类约束。跳过可选判定是**本地执行器**契约：`run --profile`（集群驱动器）不评估本地 `optional_inputs_missing` 门禁，会从提交中剪除计划期门禁关闭的规则（从集群结果计数中省略而非计为跳过），并在派发时运行时 `when` 门禁之前传播失败上游阻塞，因此该跳过/阻塞计数和必需失败判定不适用。见[可选与必需规则](../reference/workflow-format.md#optional-and-required-rules)。
- `--retry` 在标记失败前重跑失败作业最多 N 次
- 超时 `0` 表示无超时
- 规则资源约束（`threads`、`memory`）在执行前对照可用资源检查
- **预检预算：** 显式设置 `--max-threads`/`--max-memory`，或工作流声明 `[resource_budget] max_threads`/`max_memory` 时，引擎在执行开始前检查所有规则。任何需求超过有效上限的规则立即报告（快速失败），防止流水线中途失败。工作流预算是硬性、带版本上限：钳制更大 CLI 请求，更紧 CLI 请求仍优先，未显式 CLI 继承它。
- **成本预算（`[resource_budget] max_cost`）：** 可声明 `max_cost = { amount = 10.0, currency = "USD", cpu_second_rate = 0.0001 }`。声明本身在加载时校验——`validate` 和 `lock` 以与 `run` 相同的消息拒绝畸形预算（`amount` 为零或非有限、负费率、无正费率或未知的 `on_unknown`）。不同于上述预检上限，强制执行是**运行时**门禁：规则完成时从资源账本累计，达到 `amount`——或默认 `on_unknown = "refuse"` 下累计未知——调度器不派发新就绪规则。在途规则如实结算：跑完，不杀死或回滚。无在途且有 pending 规则时以 `cost_budget_exceeded` 中止（检查点已保存，消息注明方法、累计金额或“unknown”、上限和未知剩余量，非零退出）；锁存停止优先于 DAG 死锁诊断，因此剩余规则阻塞于失败上游的受限运行绝不会误报“Deadlock detected”。若在最后一次结算时突破上限（无未派发工作），运行按自身计数结束，汇总仍带 `cost_budget` 详情——本地和集群均可见，集群绝不会把后来的 deadline/stall 失败重新标为预算停止。累计依赖逐规则 CPU 秒和 GB 秒；未报告指标使累计为 `null` 而非 `0`。`on_unknown = "report"` 继续运行，并把无法界定的剩余量呈现出来：运行汇总携带 `cost_budget`（`accrued: null`、`unknown_rules`、`on_unknown: "report"`、`pending_ready: []`），控制台打印列出问题规则的 `Cost budget:` 行，`report --resource-ledger` 显示相同的累计。币种不匹配始终失败关闭。无 `max_cost` 工作流不变。见[资源预算](../how-to/resource-tuning.md#resource-budgets)。
- **后端预检：** 任何规则执行前，待执行规则每个唯一环境规范验证一次——缺失后端（`conda`、`mamba`、`pixi`、`docker`、`singularity`、`modules`）或不可解析 HPC 模块（失败中注明）使运行中止，每根因合并一条并显示“no rules were run”（见[后端预检](#backend-preflight-fail-fast-on-a-missing-environment-backend)）。
- **自动检测容量为软限制：** 声明需求超过主机检测线程/内存的规则不被拒绝——声明请求是工具上限（常为上游 HPC 标签），不是调度需求。引擎警告并钳制池预留，使超容量规则独占运行（串行化）而非阻塞工作流。
- **CPU 超订阅警告：** 引擎将每个调度并行波次最坏需求（`min(-j, wave width) × 最重规则线程数`，两者均钳制到有效池上限）与检测 CPU 比较，≥80% 警告——相当于内存钳制警告。估算仅覆盖运行将执行规则（含 `-t`/`--module` 过滤）。留有余量的上限静默；达到或高于主机仍警告。见[CPU 超订阅警告](../how-to/resource-tuning.md#cpu-oversubscription-warning)。
- **死锁检测：** 有 pending 规则、无运行且无一可变为就绪（通常上游失败）时，引擎报告 `Deadlock detected: N rules stuck` 并列出卡住规则。资源等待不会死锁：超容量请求被钳制，显式预算违规在任何规则运行前快速失败。
- **目标感知执行：** `-t` 支持前缀——`-t al` 匹配所有以 "al" 开头规则。类似 `make <target>` 运行子集。仅执行指定目标及传递上游依赖；排除下游。
- **默认目标：** 未用 `-t` 或 `--module` 选择时，`run`/`dry-run` 构建标记 `target = true` 的规则及其传递生产者。无标记则运行完整 DAG（向后兼容）；显式 `-t`/`--module` 始终优先。
- **中止取消语义：** 快速中止时仅被中止*杀死*的规则（信号死亡、无退出码）记录为**取消**而非失败——排除 `failed_rules` 和失败计数，按跳过叙述。自身失败的兄弟（有退出码）保留失败记录。`run --profile` 相同：驱动器快速中止取消的兄弟记录 `CANCELLED`，排除 `failed_rules`、失败计数和 `Failed rules:` 列表。检查点逐规则 `rule_runs` 通过 `status`/`skip_reason`/`signal` 区分。
- `--max-threads 0` 或 `--max-memory 0` 自动检测系统资源
- **cgroup 感知自动检测：** Linux 自动内存上限钳制到适用于引擎进程的最紧 cgroup v2 `memory.max`——容器上限、systemd 用户 slice（`user@.service` 加 `MemoryMax=`）或 `systemd-run --user -p MemoryMax=…` scope。主机 RAM 数字忽略这些限制：1007G 机器用户 slice 限制会话 512G 时，按 1007G 调度会在 cgroup 内承诺内核无法支持的内存，OOM killer 拆除运行（退出 137 级联快速中止健康规则）。钳制生效时引擎记录 `cgroup memory limit is below the detected host memory` 警告并注明两数值。相同钳制适用于 `{effective_memory_mb}` 和容器 `--memory` 上限。长队列运行长期停在限额时配 `--retry`，避免瞬态 OOM 杀死整个运行。CPU 侧也考虑 cgroup：检测器（`num_cpus`）遵循 affinity/cpuset **和** cgroup v1/v2 CPU 配额（`container --cpus`、systemd `CPUQuota=`、`cpu.max`），因此自动线程上限、`{effective_threads}` 和超订阅警告已反映配额。
- 每环境首次使用前自动设置（conda、pixi、docker、singularity、venv）
- 环境已预构建时用 `--skip-env-setup` 避免冗余设置
- 用 `--cache-dir` 跨运行持久化环境设置状态以加快启动（用 `oxo-flow env gc` 回收陈旧条目——旧运行后老化清扫已退役）

!!! info "中文翻译说明"
    本页由 coding agent 直接依据英文原文逐页翻译；命令、代码、路径和诊断标识符保持不变。如语义存在疑问，请以英文原文为准；欢迎提交术语或译文修正。

    [阅读英文原文](https://oxo-flow-docs.invalid/latest/commands/run/)
