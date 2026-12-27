# 执行后端 {#execution-backends}

!!! info "中文翻译说明"
    本页由 coding agent 直接依据英文原文逐页翻译；命令、代码、路径和诊断标识符保持不变。如语义存在疑问，请以英文原文为准；欢迎提交术语或译文修正。

    [阅读英文原文](https://oxo-flow-docs.invalid/latest/reference/execution-backends/)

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

- `submit`——SLURM 用 `sbatch --parsable <script>`（stdout 为裸作业 ID，或配置了集群名时的 `<jobid>;<cluster>`——取数字头——修复旧包装脚本的 `--dependency=afterok:Submitted batch job N` 陷阱）；PBS 输出裸 ID；SGE/LSF ID 从提交语句解析。所有 ID 捕获共用 `parse_job_id`，状态行解析共用 `parse_status_line`，包括 `12345_12` 等数组元素。
- `poll`——`squeue -j <ids> --noheader -o "%i|%T"` 及各后端等价命令。PBS 与 LSF 的按 ID 列表与 `cluster status` 共用同一调用表（`qstat -x <ids>` / `bjobs -a <ids>`）；即使调度器以非零状态退出，轮询器也会解析 stdout 行：在运行/已结束混合 ID 列表下，OpenPBS `qstat` 会以 35 退出、`bjobs` 会以 1 退出，但仍打印在运行的行——这是正常轮询，而非空答案。只有启动失败或非零退出且无任何可解析行时，这些 ID 才对会计探测保持缺席。
- `cancel` / `logs`——`scancel` / 调度器记录（`sacct` 及等价命令；`cluster logs` 在 SLURM 上另回退至 `scontrol show
  job`）。`sacct` 状态若带截断标记（`+`，如 `CANCELLED+` / `COMPLETED+`），按同一状态词落定。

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

## 放置适配器（issue #1663） {#placement-adapters-issue-1663}

`[cluster.placement]` 是一个调度器无关的引擎（[`oxo_flow_core::placement`]），作用于归一化节点清单（`name`、分区成员关系、可用状态、总/已分配 CPU 与内存、总/已分配 GPU），每个文件型 HPC 调度器各有一个探测和一个提交覆盖适配器。配置与选择语义记录在[工作流格式参考](./workflow-format.md)中；此表记录各适配器的命令、解析字段和覆盖语法。

| 后端 | 探测命令 | 解析字段 | 提交覆盖（脚本路径之前） |
|---|---|---|---|
| SLURM | `scontrol show node -o` | `NodeName`、`Partitions`（缺失、空或 `(null)` 的 `Partitions` 节点作为池外节点跳过）、`State`（基本 `IDLE`/`MIXED`/`ALLOCATED` 加可选安全标志 `DYNAMIC`、`DYNAMIC_NORM`、`CLOUD`）、`CPUAlloc`/`CPUTot`、`RealMemory`、`AllocMem`/`AllocTRES mem` 或 CR_CPU 集群上的 `FreeMem`、`CfgTRES gres/gpu`（或带类型的 `gres/gpu:<model>`）或剥离 `(...)` 后缀的 `Gres gpu:…` | `--partition=<p> [--nodelist=<n>]`；调度器回退 `--partition=p1,p2` |
| PBS/Torque | `pbsnodes -a`（文本或可识别 JSON） | PBS Pro：`state`、`queue`、`resources_available.ncpus`/`mem`、`resources_assigned.*`，可选 `ngpus`/`gpus`；TORQUE：`state`、`np`、复合 `status`（`ncpus`、`totmem`/`physmem`/`availmem`，单位 kb）、`jobs` 列表（`slot/jobid`、`jobid/slot`、独立 jobid）、NUMA `available_cores`/`available_threads`、`gpus`/`gres` | `-q <p> -l` 加完整资源列表：PBS Pro 保留脚本资源并加 `host=<n>`；TORQUE 用 `nodes=<n>:ppn=<threads>` 替换 `nodes=` 并保留所有其他脚本资源；计划期拒绝调度器回退 |
| SGE | `qhost -q -F -st`（旧版 SGE 拒绝 `-st` 时回退 `qhost -q -F`） | 按表头索引的 `NCPU`、`MEMTOT`、`MEMUSE`；队列行 `<qname> <type> <reserved>/<used>/<avail> [state]`（可用状态仅空/`-`）；资源行 `<src>:<name>=<value>`，含小数 `gpu` 计数（`2.000000[/4.000000]`） | `-q <p> [-l h=<n>]`；调度器回退 `-q p1,p2` |
| LSF | `bhosts -X`、`lshosts`、`lsload`、`bqueues -l <partition>`，可选 `bhosts -gpu` | 来自 `bhosts` 的状态/`MAX`/`NJOBS`；来自 `lshosts` 的 `ncpus`/`maxmem`/`RESOURCES ngpus=`；来自 `lsload` 的可用 `mem`；来自 `bqueues` 的 `HOSTS`（`all`、`alllocal`、`allremote`、`none`、主机组、冒号带空格的节键）；来自 `bhosts -gpu` 的 GPU 行 | `-q <p> [-m <n>]`；调度器回退 `-q "p1 p2"` |

值得了解的细节：

- **失败关闭解析。** 任何格式错误/不完整的探测输出都会使本次尝试失败；`probe_timeout` 约束每条命令并在超时后杀死探测的进程组；失败以及缺少已配置池分区的快照会重试一次（`PROBE_ATTEMPTS = 2`），然后采用配置的回退（或对 `fallback = "fail"` 失败关闭）。终止性失败在本次运行内缓存 30s，使大规模就绪波次不会重放超时链。某个 `match` 维度值未知的节点不匹配。
- **SLURM 内存与状态。** 当该分配为正时，空闲内存为 `RealMemory − max(AllocMem, AllocTRES mem)`；在 `CR_CPU` 集群（`AllocMem=0`，`AllocTRES` 中无 `mem`）上改用节点的 `FreeMem`。如果 `FreeMem` 也缺失，空闲节点视为完全空闲，已分配节点的内存为未知（失败关闭）。可用状态为基本 `IDLE`/`MIXED`/`ALLOCATED`，且只允许良性标志 `DYNAMIC`、`DYNAMIC_NORM`、`CLOUD`（因此 `IDLE+DYNAMIC`、`IDLE+CLOUD` 等可用）；其他任何标志（`DRAIN`、`DOWN`、`RESERVED`、`MAINT`/`MAINTENANCE`、`POWERED_DOWN`/`POWER_DOWN`、`PLANNED`、`PERFCTRS`、`REBOOT_ISSUED`、`INVALID_REG` 等）都排除该节点。
- **PBS/TORQUE。** 节点属性 `queue =` 将该节点限制到该队列；没有该属性的节点未关联，可参与每个池分区（PBS 语义）。PBS Pro/OpenPBS 字段按原样解析；TORQUE `np` 给出 CPU 总量（回退状态 `ncpus`），status 的 `totmem`/`physmem` 给出总内存，`availmem` 给出空闲内存（kb → MB），顶层 `jobs` 列表给出已分配 CPU，`gpus = N` / `gres` 给出 GPU 总量。TORQUE `jobs` 接受 `slot/jobid`（支持 `0-2/job` 等范围）、`jobid/slot`（如 `110298.hpc-head01/0, 110298.hpc-head01/1`）和独立 `jobid`（如 `113.torque-devtest-01`）：带槽位条目计为范围展开后唯一 `(jobid, slot)` 对的数量。独立 job ID 不暴露 CPU 数量（它们可能占用整个插槽），因此分配保持未知，CPU 匹配失败关闭——分配未知的 `job-exclusive` 节点绝不符合 CPU 规则——除非有文档记录的 NUMA 字段 `available_cores`/`available_threads` 提供空闲容量（此时 `allocated = np − available`，上限截断为 `np`）。格式错误的 job token 保持未知，而不是编造容量。只要已知容量足够，忙碌节点保持可用。输出未暴露的分配保持未知，其 `match` 维度失败关闭。可用状态包括 `mixed`、`job-shared` 和 `job-sharing`，以及 `free`、`busy`、`job-exclusive`、`time-shared`；down/offline/stale/unknown/provisioning token 排除该节点。提交时，命令行 `qsub -l` 会替换脚本的整个 `#PBS -l` 列表，因此适配器重复脚本的完整资源列表：TORQUE 发出 `nodes=<host>:ppn=<threads>` 替换脚本 `nodes=` 标记，PBS Pro/OpenPBS 保留脚本资源并添加 `host=<host>`。因此 mem/gpu/walltime（以及脚本级 `extra_args` 资源）在放置覆盖后仍保留。
- **SGE。** 在 CPU/内存中报告 `-` 的主机不可达并被排除。CPU 分配是队列行已用槽位之和，上限为 `NCPU`；没有队列行的主机 CPU 分配未知且无分区成员关系。状态字段为空/`-` 的队列行合格；任何状态标志（`u`、`a`/`A`、`C`、`s`/`S`、`d`/`D`、`E`、`c`、`o`、`P` 或其组合）都会排除该队列，但其已用槽位仍计数。`qhost -q -F -st` 提供 `available/total`；旧版 SGE 拒绝 `-st` 时，回退 `qhost -q -F` 仅报告可用量，建模为已观测空闲容量，总量/分配未知（不为 `least-allocated` 编造 0% 分配）。十进制值（`2.000000`）按浮点解析；小数 GPU 计数（如 `0.5`）作为未知拒绝而非四舍五入。站点特定 GPU complex 名（如 `cuda`）保持未知。
- **LSF。** `bhosts` 不报告已分配槽位；`NJOBS`（上限为 `MAX`）被视为已占用槽位，保守地排除可能仍有空闲槽位的节点。空闲内存为 `maxmem − lsload mem`；在三个主要输出中任一缺失的主机都是部分快照失败。GPU 容量为尽力而为（`bhosts -gpu` 行数；否则 `lshosts` 中数字 `ngpus=` 给出总量但分配未知，使 GPU 匹配失败关闭）。`bqueues -l` 的 `HOSTS` 关键字 `all`、`allremote` 和 `alllocal` 展开为探测到的集群清单中的所有主机（适配器没有本地/远程拓扑区分）；主机组（`name+N`）、未知主机名和 `HOSTS: none` 将该队列标记为未解析/空——绝不会被路由，但其他队列仍可用且快照覆盖不会失败；`KEY : value` 头（冒号前有空格）终止 `HOSTS` 节。
- **在途预留。** 新探测分配仅在高出基线并完全覆盖某个待处理预留时（`observed >= baseline + reservation`）才计入该预留；较小的增量（部分反映或部分外部分配）使预留保持完整计数并可能过度扣除。残余近似：在没有逐作业调度器查询时，至少与待处理预留一样大的外部分配无法与该预留自身的已反映分配区分，并可能将其计入（残余少扣）。
- **待处理原因。** 仅启用放置的运行会查询它们（关闭特性的运行不发出额外调度器调用，并保持 `pending for Ns`）：在可用时，`WAITING` 事件追加调度器待处理原因——SLURM `squeue -j <ids> --noheader -o "%i|%r"`（`Resources`、`Priority`、`Dependency`、`JobArrayTaskLimit` 等）、PBS `qstat -f` 的 `comment`；SGE/LSF 仅回退到已等待时间。查询受 `probe_timeout` 约束，并使用相同的进程组杀死路径。
- **提交错误** 追加所选放置上下文（`chosen placement: partition '<p>', node '<n>'` 或 `(node chosen by scheduler)`），保留调度器自身错误文本。

## 无集群测试 {#testing-without-a-cluster}

工作区在 `tests/fixtures/mock-scheduler/` 提供**模拟 SLURM 调度器**——shell 垫片（`sbatch`、`squeue`、`scancel`、`sacct` 和 `scontrol`）在后台真实执行提交脚本，并在 `$MOCK_SCHEDULER_DIR` 记录作业状态。集成测试用 `.with_scheduler_dir(...)` 和 `.with_env("MOCK_SCHEDULER_DIR", ...)` 构造 `ClusterExecutor`，在 CI 中无需集群即可经驱动运行完整工作流。垫片复现两项真实调度器行为：`sbatch` 立即返回（作业输出管道完全脱离），失败作业仍记录终态。

对于放置测试，`scontrol show node -o` 读取 `$MOCK_SCHEDULER_DIR/scontrol.out`（或针对重试/部分快照序列的逐次调用 `scontrol.call-1`、`scontrol.call-2`、…），回退到内置双分区夹具 `nodes.scontrol`（内存饱和的 CPU 分区、一个被排空的 CPU 节点、一个带 4 个 GPU 的空闲 GPU 节点、一个 DOWN 的 GPU 节点）。每次探测调用记录到 `scontrol-calls.log`（关闭该特性的测试断言此文件从不出现）；`scontrol.fail` / `scontrol.delay` 模拟失败/超时。模拟 `sbatch` 记录完整提交 argv 行以及 `--partition`/`--nodelist` 值，可通过 `$dir/fail-submit` 拒绝提交，并支持 `MOCK_SCHEDULER_PENDING_MS` / `MOCK_SCHEDULER_PENDING_REASON` 以便测试 `WAITING` 待处理原因；模拟 `squeue` 格式化 `%r`、`%P` 和 `%N`。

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

轮询得到的判决并非最终结论：驱动在落定前会把轮询到的完成态与会计存储对账。SGE 的删除状态（`d`、`dr`、`dt`、`dR`）不是判决——`qstat` 将其报告为 `unknown`，轮询器随后向 `qacct` 查询作业的终态。若作业轮询为完成但会计记录显示失败或取消（或报告了非零退出码），作业按失败/取消落定，并在 `skip_reason` 中注明会计判决——运行绝不会在会计退出码非零时记为 `Success`。`cluster status` 使用同一状态表，因此正在删除的作业在那里同样显示 `unknown`。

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
