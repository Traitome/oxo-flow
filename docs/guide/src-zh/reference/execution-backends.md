# 执行后端 {#execution-backends}





!!! info "中文翻译说明"
    本页由 coding agent 直接依据英文原文逐页翻译；命令、代码、路径和诊断标识符保持不变。如语义存在疑问，请以英文原文为准；欢迎提交术语或译文修正。

    [阅读英文原文](https://traitome.github.io/oxo-flow/latest/reference/execution-backends/)

oxo-flow 在任何执行开始前计算完全确定的**静态计划**——拓扑顺序、并行组、逐规则资源声明。执行后端**不**重新理解 DAG：它们把同一计划映射到调度器 API。由于计划计算、失效和检查点格式保持单实现，dry-run 预览对每个执行器有效，本地与远程执行共享相同检查点语义。

```text
.oxoflow file ──► wildcard expansion ──► static plan ──┬─► LocalExecutor (run)
                (single implementation)               └─► ExecutorBackend (scheduler)
```

## 静态计划 {#the-static-plan}

`oxo_flow_core::backend::ScheduledPlan` 是与执行器无关的计划：

- `order`——拓扑执行顺序（`WorkflowDag::execution_order`），
- `groups`——并行组（`WorkflowDag::parallel_groups`），
- `rules`——每个可调度实例一个 `ScheduledRule`：展开规则（脚本渲染和资源指令的单一来源）、已包裹环境并折入 `cd <workdir>` 的 shell 命令、工作目录、实例级依赖，以及 `{config.x}` 绑定。

## `ExecutorBackend` trait {#executorbackend-trait}

```rust
#[async_trait::async_trait]
pub trait ExecutorBackend: Send + Sync {
    fn name(&self) -> &'static str;
    fn render_script(&self, rule: &ScheduledRule) -> Result<String>;
    async fn submit(&self, script_path: &Path) -> Result<String>;
    async fn poll(&self, job_ids: &[String]) -> Result<HashMap<String, BackendJobStatus>>;
    async fn cancel(&self, job_id: &str) -> Result<()>;
    async fn logs(&self, job_id: &str) -> Result<String>;

    // Provided methods (defaults shown):
    fn render_array_script(&self, rule: &Rule, cmd_dir: &str, count: usize)
        -> Result<String>  // default: Err "does not support job arrays"
        — render one ARRAY script for `count` same-rule instances whose
          per-index commands live in `cmd_dir`; backends without array
          support error and the driver falls back to per-job submission
    async fn terminal_status(&self, job_id: &str) -> Option<TerminalRecord>
        // default None — terminal record from the scheduler's accounting
        // store; None keeps the job in flight
    fn polls_elements_directly(&self) -> bool
        // default false — true when poll resolves individual array
        // elements: SLURM's `{base}_{index}` ids, Kubernetes Indexed Job
        // completion indexes, AWS Batch child job ids, GCP Batch task
        // indexes. PBS/SGE/LSF list only the base id through this
        // adapter's invocations (issue #136 H4)
}
```

首个实现 `ClusterExecutor`（SLURM/PBS/SGE/LSF，后扩展 k8s 和 AWS/GCP/腾讯 Batch 后端）使用既有指令生成器（`core/cluster.rs`，未改）渲染脚本并执行真实提交与跟踪：

- `submit`——SLURM 用 `sbatch --parsable <script>`（stdout 为裸作业 ID，修复旧包装脚本的 `--dependency=afterok:Submitted batch job N` 陷阱）；PBS 输出裸 ID；SGE/LSF ID 从提交语句解析。所有 ID 捕获共用 `parse_job_id`，状态行解析共用 `parse_status_line`，包括 `12345_12` 等数组元素。
- `poll`——`squeue -j <ids> --noheader -o "%i|%T"` 及各后端等价命令。
- `cancel` / `logs`——`scancel` / 调度器记录（`sacct` 及等价命令；`cluster logs` 在 SLURM 上另回退至 `scontrol show
  job`）。

## `BackendDriver` {#backenddriver}

`oxo_flow_core::backend::driver::BackendDriver` 通过后端执行 `ScheduledPlan`。它绝不决定*运行什么*——调用方用共享失效谓词（与 dry-run 预览相同）计算将运行集合。驱动：

- 每次提交最多 `max_submitted` 个在途作业（pending + running）的一波，
- 按 `poll_interval` 轮询并将终态作业落为 `JobRecord`——与本地执行器相同记录类型，检查点记录形状一致，
- 传播失败：失败规则的依赖者被跳过（`blocked by failed upstream dependency`），
- 提交错误和轮询超时时取消所有在途作业，
- 写入可 grep 的运行目录：`events.jsonl`（仅追加、事实来源）和 `jobs/<rule>/` 下的 `job.sh`、`job.id`、`status.json`。内容寻址仅保留在检查点内——绝不出现在路径，
- 通过两个钩子（`on_checkpoint`、`merge`）支持检查点重入，使动态发现的实例在同一运行执行（见下文[检查点重入](#checkpoint-re-entry)）。

`DriverConfig` 提供开关及默认值（此表是驱动默认值的唯一来源——其他页面链接而非重述）：

| 字段 | 默认值 | 含义 |
|---|---|---|
| `max_submitted` | `50` | 槽位释放前补充提交前的在途作业数（pending + running） |
| `max_array_size` | `1001` | 调度器数组上限——较大组拆为多个数组 |
| `no_arrays` | `false` | 设为每实例独立提交作业 |
| `poll_interval` | `5s` | 调度器轮询间隔 |
| `poll_timeout` | `None` | 总墙钟预算；未设置表示运行至终态 |

`[cluster]` profile 块覆盖 `max_submitted`、`max_array_size` 和 `poll_interval`（见[集群提交](../commands/run.md#cluster-submission)）；`no_arrays`、`poll_timeout` 和默认值本身为驱动内部设置。

## 无集群测试 {#testing-without-a-cluster}

工作区在 `tests/fixtures/mock-scheduler/` 提供**模拟 SLURM 调度器**——shell 垫片（`sbatch`、`squeue`、`scancel`、`sacct`）在后台真实执行提交脚本，并在 `$MOCK_SCHEDULER_DIR` 记录作业状态。集成测试用 `.with_scheduler_dir(...)` 和 `.with_env("MOCK_SCHEDULER_DIR", ...)` 构造 `ClusterExecutor`，在 CI 中无需集群即可经驱动运行完整工作流。垫片复现两项真实调度器行为：`sbatch` 立即返回（作业输出管道完全脱离），失败作业仍记录终态。

P1 验收测试（`tests/cluster_backend.rs`）断言核心声明：

- 同一工作流的本地执行和后端执行产生相同检查点语义（完成集合、基准、输入清单）及相同输出，
- dry-run 预览的将运行集合等于驱动提交集合，
- 轮询超时会取消在途作业。

`run --profile <NAME>` 在 profile 含 `[cluster]` 块时驱动后端（见[集群提交](../commands/run.md#cluster-submission)）。其提交集合为 dry-run 预览将运行集合并上运行 `force_rules`——与本地执行器相同绕过集，因为集群路径运行时 `run` 已应用并持久化失效分析。随后 `when` 门禁优先于 `force_rules`：`when`-false 规则绝不提交，即使配置漂移失效会强制它，与本地执行器门禁顺序一致，使共享输出的互斥变体永不竞争（issue #1576）。

运行时数据依赖 `when` 门禁在派发时重新评估（issue #1627）：规则声明依赖落定后，驱动调用与本地执行器相同的执行期求值器——类型化 `[config]` 值加合并通配符作用域、运行工作目录和工作流根——并将派发时为假的门禁记录为 `Skipped`，不提交调度器作业。求值器 panic 为 `Failed` 规则（退出 `-1`、无 `when` 判决、依赖者受阻）；求值被中断为 `Cancelled`。必需门禁失败或取消遵循与已落定必需失败相同的快速中止契约（取消在途作业、不再派发后续波次、仍有未运行规则时返回必需失败中止错误）。依赖者按本地路径释放，计划期假规则保持剪除。检查在规则就绪时运行，因此门禁只能读取声明上游依赖生成的文件；无关规则写入的文件在此与本地执行器一样存在竞态。

`tests/cluster_run_profile.rs` 将该组合固定为本地执行器在相同状态下的实际执行行为。

后端成熟度（详情和审计链接索引见 [`docs/superpowers/README.md`](https://github.com/Traitome/oxo-flow/blob/main/docs/superpowers/README.md)）：

| 后端 | 状态 | 实测证据 | 缺口 |
| :--- | :--- | :--- | :--- |
| Kubernetes | 在测试范围内实时 qualified | 单节点 k3s（2026-11-24）、双节点 k3s + NFS（2026-11-26；Indexed 数组逐元素、资源强制放置、`provenance verify` 3/3），以及 **kind 实时矩阵（2026-12-07）**（[审计](https://github.com/Traitome/oxo-flow/blob/main/docs/superpowers/audits/kubernetes-live-matrix-2026-12-07.md)）：PVC 卷（动态 local-path 供给及输出主机可见的静态 PV）、基于镜像的环境渲染、SIGINT 取消对账、驱动被 SIGKILL 后崩溃恢复重新附着（resume 采用活动 Job，无重复提交）、`resume --abandon-jobs` 取消活动 Job，以及三节点 kind 集群（control-plane + 两 worker）经 NFS PVC 以镜像模式运行；`provenance verify` 闭合基线 2/2、镜像 6/6、静态 PVC 1/1、多节点 3/3 | HA/多 control-plane 和云提供商卷；kind 节点是单主机容器（单内核），未演练节点丢失和真正多主机网络；引擎不回收已完成 Job |
| 腾讯 Batch | 原型 | 2026-11-26：命名计算环境提交达到 `SUCCEED`；poll、`DescribeTaskLogs`、`TerminateJob` 已验证 | 无实时数组或产物拉取活动 |
| AWS Batch | 原型 | 仅 CLI 包装器、mock/wire 测试 | 未运行实时活动（无凭据）；#1390 关闭为不计划 |
| GCP Batch | 原型 | 仅 CLI 包装器、mock/wire 测试 | 未运行实时活动（端点不可达）；#1390 关闭为不计划 |
| SLURM / PBS / SGE | 支持 | 时点真实调度器矩阵（OpenPBS 23.06、SoGE 8.1.9；2026-09） | 不逐提交重跑 |
| LSF | 实验性 | 无 | 社区版受 IBMid 门禁；语义对照 IBM bsub 交叉检查 |

凡暴露元素级状态的后端均实现逐元素落定（SLURM `{base}_{index}` ID、Kubernetes Indexed 完成索引、AWS Batch 子 ID、GCP Batch 任务索引）。SLURM 分组排队形式（`131095_[1-2]`）按索引范围匹配请求元素 ID（无固定数组大小上限），因此仍 pending 的元素继续等待，而非视为不在队列。PBS/LSF/SGE 和腾讯数组按数组 base ID 轮询；其元素记录在 `skip_reason` 中注明汇总判决来源，不编造 base 级退出码或资源数。缺失会计数据为未知（`exit_code: null`），绝非 `0`。

云后端家族（AWS/GCP/腾讯 Batch）在 CLI 包装器后仅为原型；AWS Batch 和 GCP Batch 阻塞在该层，实时活动前提见 [`cloud-live-campaigns-todo-2026-11-26.md`](https://github.com/Traitome/oxo-flow/blob/main/docs/superpowers/audits/cloud-live-campaigns-todo-2026-11-26.md)。将任何后端描述为生产就绪前请查审计账本。

新鲜度说明：真实调度器矩阵是时点活动。针对当前行为引用前，本地重跑 `scripts/real-cluster-matrix/`（其运行器传播案例失败）。

会计数据在作业落定时每作业读取一次，而非每次轮询读取，同时供给运行目录和检查点基准——见[完成作业记录什么](../commands/run.md#what-a-finished-job-records)。后端只报告其存储可证明内容：SLURM 从 `sacct` 读取退出码、耗时、峰值 RSS 和总 CPU（峰值内存来自 step 行，SLURM 将其置于该处——allocation 行为空），PBS 和 SGE 报告等价 `resources_used` / `ru_*` 字段，LSF 仅报告状态。

### 资源会计覆盖 {#resource-accounting-coverage}

规范化 `oxo-flow.resource-ledger/v1` 文档（`oxo-flow report
--resource-ledger`）读取集群路径持久化的 `resource_usage` 记录。每个指标为 `Option`：后端无法证明的值保持未知，每条记录带 `ResourceSource` 指明后端、工具和原始字段——绝不合成零。

| 字段 | local | SLURM (`sacct`) | PBS (`qstat -x`) | SGE (`qacct`) | LSF (`bacct`) | SLURM 回退 (`scontrol`) | k8s / AWS / GCP / 腾讯 |
|---|---|---|---|---|---|---|---|
| 墙钟/耗时 | 采样 | `ElapsedRaw`/`Elapsed` | `resources_used.walltime` | `ru_wallclock` | — | — | — |
| CPU 秒 | 采样（规则进程子树） | `TotalCPU`（step 行最大值） | `resources_used.cput` | `cpu` | — | — | — |
| 峰值 RSS 字节 | 采样子树 | `MaxRSS`（step 行最大值） | `resources_used.mem` | `ru_maxrss` | — | — | — |
| I/O 字节 | Linux `/proc/<pid>/io` | `AveDiskRead`/`AveDiskWrite` | — | — | — | — | — |
| 调度器等待 | — | `Submit`→`Start` | — | — | — | — | — |
| 节点/核 | — | `NNodes` / `AllocCPUS` | — | — | — | — | — |
| 退出码 | 进程状态 | `ExitCode` | `Exit_status` | `exit_status` | 仅状态 | `ExitCode` | 经轮询器，非会计 |
| 来源 | `sysinfo` + `proc` | `sacct` + 原始字段 | `qstat -x` + 原始字段 | `qacct` + 原始字段 | `bacct` 注记 | `scontrol` 注记 | `none` 注记 |

“`—`”表示适配器不从存储解析该值；账本渲染为未知（缺席），而非实测零。LSF `bacct` 列随版本差异过大，无法盲解析，云后端在此适配器中完全不暴露会计 API。PBS/LSF/SGE 的基线数组记录会撤回逐进程数字（汇总不是单元素测量），因此这些元素报告未知内存/CPU/I/O，而非数组数字。

## GPU 映射 {#gpu-mapping}

规则通过 `resources.gpu`（简单计数）和/或 `[rules.resources.gpu_spec]`（计数加 SLURM 专属型号/内存）声明 GPU 需求。两种形式为**替代而非相加**，后端映射优先级并不统一：

- SLURM、PBS、SGE 在表存在时读 `gpu_spec`，仅缺失时回退 `resources.gpu`。
- LSF 只读 `resources.gpu`。仅 `gpu_spec` 规则不渲染 `-gpu` 指令，而是提交警告，不静默纯 CPU 运行。
- Kubernetes 和 AWS Batch 在字段存在时读 `resources.gpu`，仅缺失时回退 `gpu_spec.count`。

`0` 表示不请求 GPU，`gpu_spec.model` / `memory_gb` 是 SLURM 概念。**本地执行器不映射 GPU 指令，也不跟踪 GPU 容量**；GPU 声明在那里仅为元数据（见[工作流格式](workflow-format.md#declaration-vs-enforcement)）。

| 后端 | GPU 来源 | 渲染的 GPU 指令 |
|---|---|---|
| SLURM | 存在 `gpu_spec` 时用它，否则 `gpu` | `#SBATCH --gres=gpu:<count>`——或来自 `gpu_spec` 的 `gpu:<model>:<count>` / `gpu:<model>:<count>:<memory>g`，设置 `memory_gb` 时另加 `--mem-per-gpu` |
| PBS | 存在 `gpu_spec` 时用它（仅计数），否则 `gpu` | 资源列表中 `gpu=<count>`（站点特定复杂命名） |
| SGE | 存在 `gpu_spec` 时用它（仅计数），否则 `gpu` | `#$ -l gpu=<count>` |
| LSF | 仅 `gpu`——**不映射** `gpu_spec` | `#BSUB -gpu "num=<count>"`（仅 `gpu_spec` 规则提交时警告且不渲染指令） |
| Kubernetes | 存在 `gpu` 时用它，否则 `gpu_spec.count` | `resources.limits["nvidia.com/gpu"] = "<count>"` |
| AWS Batch | 存在 `gpu` 时用它，否则 `gpu_spec.count` | `resourceRequirements` 条目 `{ "type": "GPU", "value": "<count>" }` |
| GCP Batch | 无 | **不映射**——生成器省略 allocation-policy accelerator 字段。GCP Batch 通过 `allocationPolicy.instances[].policy.accelerators[].count` 加 `allocationPolicy.instances[].installGpuDrivers` 附加 GPU，而非任务载荷 `computeResource`；GPU 供给仍属操作员基础设施（边界见 `backend/gcp_batch.rs`） |
| 腾讯 Batch | 无 | **不映射**——BatchCompute API（`2017-03-12`）的 `Task`、`AnonymousComputeEnv`/`NamedComputeEnv`、`EnvData`、`ComputeEnvData` 无 GPU 数量/类型字段；`Gpu`/`GpuCount` 仅存在于只读 `InstanceTypeQuotaItem` 目录。GPU 节点经 CVM 实例类型（如 `GN7.2XLARGE32`）选择，由 `TENCENTBATCH_INSTANCE_TYPE` 或 `TENCENTBATCH_ENV_ID` 引用的命名环境指定。声明 GPU 需求的提交会发出指明此遗漏的警告（官方数据结构：<https://cloud.tencent.com/document/api/599/15912>） |

## 假设 {#assumptions}

- 输出、工作目录和日志位于**共享存储**——每个计算节点看到相同文件，因此作业可在任意节点运行，驱动检查点记账保持有意义。
- 作业为 POSIX shell 脚本；调度器以 `/bin/bash` 运行。

## 检查点重入 {#checkpoint-re-entry}

配置界面见[工作流格式](workflow-format.md#checkpoint-re-entry)。`checkpoint = true` 规则在运行时写重入清单；完成后引擎合并新值、重新展开规则模板，并在同一运行执行新实例。本地路径（`oxo-flow run`）支持；集群提交在计划期拒绝 `checkpoint = true` 规则，而非静默跳过动态发现实例。每轮仍为静态计划，因此预览保持确定，恢复可重建相同计划。
