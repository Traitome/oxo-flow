# 在集群上运行 {#run-on-a-cluster}

!!! info "中文翻译说明"
    本页由 coding agent 直接依据英文原文逐页翻译；命令、代码、路径和诊断标识符保持不变。如语义存在疑问，请以英文原文为准；欢迎提交术语或译文修正。

    [阅读英文原文](https://oxo-flow-docs.invalid/latest/how-to/run-on-cluster/)

本指南介绍如何在 HPC 和云后端上执行 oxo-flow 工作流：HPC 调度器包括 SLURM、PBS、SGE 和 LSF，云运行还包括 Kubernetes、AWS Batch、GCP Batch 和腾讯 Batch。

---

## 概述 {#overview}

oxo-flow 的集群模块将每条规则转换为集群任务提交。`.oxoflow` 文件中声明的资源需求（`threads`、`memory`、`gpu`、`time_limit`）会映射到相应的调度器指令。`disk` 字段**不会**映射到任何调度器指令——它只在 `oxo-flow run` 期间产生本地警告。

访问调度器有两种方式，适用于不同任务：

| | 功能 | 使用场景 |
|---|---|---|
| `run --profile <NAME>` | 提交任务、跟踪至完成并更新检查点 | 正常执行——希望工作流实际运行 |
| `cluster submit` | 写入任务脚本后停止 | 希望在提交前检查或手动编辑脚本 |

`run --profile` 是日常路径；它继承 `run` 的全部能力——通配符展开、检查点/恢复、`--samples`、`--rerun`、配置变更失效，以及分发时重新评估 `when`（运行时 `when` 门禁在声明依赖全部稳定后由提交主机决定，因此运行时互斥选择的变体不会在共享输出上竞争）。`[cluster]` profile 配置块见[集群提交](../commands/run.md#cluster-submission)。`cluster submit` 仍是应急出口，下文详述。

`cluster submit` 写入每条规则的脚本，且除非传入 `--with-dependencies`，否则不会写入 `submit.sh`。当计划存在规则依赖时，省略包装器会打印警告，说明扁平调度器命令忽略依赖顺序，并在 SLURM/PBS/SGE/LSF 上指向 `--with-dependencies`（因为云后端生成的 `submit.sh` 不连接任务依赖，提示会改为指向 `run --profile`）；`--dry-run` 会首先说明如何在不写入的情况下生成 `submit.sh`，在云后端上则指向 `run --profile`，并将扁平 glob 标记为手动回退。扁平/单规则计划保留简单的 `Submit with:` 提示。

所有集群路由入口共享相同的计划门禁（issue #1659）：`run --profile`、`cluster submit`（真实提交和 `--dry-run`——在写入输出目录/`logs/`/脚本/包装器之前拒绝），以及 profile 路由到集群时的 `dry-run
--profile`（不可运行、非零退出，JSON `blocked` 中包含 `kind: "cluster_plan_gate"` 条目，且没有 `To execute:` 提示）。如果计划中可运行规则声明了 `checkpoint = true`、`localrule = true` 或 `scratch = true`，则会被拒绝，并给出相同的可操作消息，列出所有违规者（已排序；包括展开/默认的 `sample_pattern` 和重入重放实例），云后端也适用相同门禁。对于生产者位于计划中的延迟 `output_pattern` 使用方模板，`cluster submit` 和集群路由的 `dry-run --profile` 按模板名检查；`run --profile` 在提交前重新检查每个运行时发现的实例。Dry-run 还会从失效后检查点只读重放持久化的 `checkpoint.output_pattern_domains`（已应用配置/输入失效，与 `run --profile` 重放的快照一致），因此即使生产者是已完成跳过，且失效生产者的陈旧域未被复用，重放的非跳过使用方实例也会受到相同门禁。静态 `when`-false 规则在所有入口上都不可运行（`cluster submit` 将其从渲染集合中剪除）。可运行的 `dry-run --profile` 建议会携带实际的 `--profile <name>`、`-d`/选择标志和非敏感配置覆盖（敏感项省略），而不是本地 `-j` 提示。

**环境包装自动应用**——conda、mamba、docker、singularity/apptainer、pixi、venv 和 modules 环境都会包装到生成脚本中。每条规则应用**一个**后端：只声明一个后端时直接使用；声明多个后端时必须指定显式 `prefer = [...]` 优先顺序（issue #1605；提交主机上第一个可用候选胜出，多后端规范缺少 `prefer` 时以 `E026` 失败）。选择在提交主机上解析并写入任务脚本——不探测计算节点可用性；使用 `OXO_FLOW_ENV_PREFER` / `[cluster] environment_prefer` 为站点固定顺序。例如同时声明 `singularity` 和 `modules` 会明确失败，而不是静默丢弃模块加载。

对于 `modules` 后端，本地 `env check` 和 `run` 预检/引导会在规则 shell 的环境策略下（规则 `envvars`、`OXO_FLOW_ENV_PASSTHROUGH`；环境中的 `MODULEPATH` 被隐藏），通过执行主机的模块系统顺序加载声明模块，在报告环境就绪前捕获非零退出和即使退出码为 0 也会打印的失败诊断；每次探测受 `OXO_FLOW_MODULE_PROBE_TIMEOUT_SECS` 限制（默认 30 秒）。见[环境包装](#environment-wrapping)和[`env check`](../commands/env.md#env-check)。`cluster submit` 将 `module load` 渲染到任务脚本，但不探测计算节点模块；请在具有集群模块路径的节点上运行 `oxo-flow env check`（或依赖任务脚本的 `module load` 失败），以预先验证站点模块名称。

---

## 支持的调度器 {#supported-schedulers}

| 调度器 | 状态 | 成熟度 | 指令前缀 |
|---|---|---|---|
| **SLURM** | 支持 | 生产部署 + CI 模拟调度器（运行证据；并非每次提交都进行真实测试） | `#SBATCH` |
| **PBS/Torque** | 支持 | 真实调度器矩阵，OpenPBS 23.06（2026-09-22/23 测试活动；并非每次提交都重跑） | `#PBS` |
| **SGE** | 支持 | 真实调度器矩阵，SoGE 8.1.9（2026-09-22/23 测试活动；并非每次提交都重跑） | `#$` |
| **LSF** | 支持 | 实验性——无真实测试活动；指令/状态语义已对照 IBM bsub 参考交叉核查 | `#BSUB` |
| **Kubernetes** | 支持（规范生成 + 共享文件系统执行） | 原型——**真实双节点 k3s 测试活动（2026-11-26）**：独立内核、NFS 工作目录、跨节点 Indexed 数组、资源强制放置和镜像渲染；不可渲染环境使用包装器回退。**kind 真实矩阵（2026-12-07）**：PVC 卷（动态 local-path 和静态 PV）、镜像模式、SIGINT 取消对账、崩溃恢复重新挂接（SIGKILL 驱动，恢复接管存活 Job 且不重复提交），以及三节点 kind 集群（控制平面 + 两个工作节点）上的 NFS PVC 镜像模式运行——剩余缺口是 HA/多控制平面和云提供商卷（[详情](../reference/execution-backends.md)、[k3s 审计](https://github.com/Traitome/oxo-flow/blob/main/docs/superpowers/audits/kubernetes-multinode-2026-11-26.md)、[kind 矩阵](https://github.com/Traitome/oxo-flow/blob/main/docs/superpowers/audits/kubernetes-live-matrix-2026-12-07.md)） | `k8s Job` |
| **AWS Batch** | 支持（规范生成） | 原型——CLI 包装器（`aws`），仅模拟/协议测试；未进行真实测试活动（前置条件见[云真实测试 TODO](https://github.com/Traitome/oxo-flow/blob/main/docs/superpowers/audits/cloud-live-campaigns-todo-2026-11-26.md)，#1390 已关闭并标记为不计划实施） | `aws-batch` |
| **GCP Batch** | 支持（规范生成） | 原型——CLI 包装器（`gcloud`），仅模拟/协议测试；未进行真实测试活动（GCP 端点不可达；见[云真实测试 TODO](https://github.com/Traitome/oxo-flow/blob/main/docs/superpowers/audits/cloud-live-campaigns-todo-2026-11-26.md)，#1390 已关闭并标记为不计划实施） | `gcp-batch` |
| **腾讯 Batch** | 支持（规范生成 + 真实核心路径） | 原型——CLI 包装器（`tccli batch`）；**真实测试活动 2026-11-26**：命名计算环境提交达到 `SUCCEED`，轮询、日志解码和取消均已验证；无真实数组或产物拉取测试活动（[审计](https://github.com/Traitome/oxo-flow/blob/main/docs/superpowers/audits/tencent-batch-live-2026-11-26.md)、[静态审计](https://github.com/Traitome/oxo-flow/blob/main/docs/superpowers/audits/cloud-cli-accuracy-2026-11-26.md)） | `tencent-batch` |

**逐元素结果。** 当后端暴露独立调度记录时，数组元素按自己的记录结算（SLURM `squeue` ID、Kubernetes Indexed 完成索引、AWS Batch 子任务 ID、GCP Batch 任务索引）；一个失败元素绝不会把成功的兄弟元素标记为失败，缺少计费记录时退出码保持未知，绝不是 `0`。SLURM 的分组待处理行（`131095_[1-2]`）会按请求元素 ID 的范围形式匹配（任意数组大小，无固定上限），因此排队中的数组实例会继续等待，而不是被结算为失败。PBS/LSF/SGE 和腾讯 Batch 按数组基础 ID 轮询；其逐实例记录在 `skip_reason` 中注明聚合来源，且不携带基础级退出码或资源数值。

在失败/重试/产物矩阵建立之前，AWS Batch 和 GCP Batch 未获得真实测试活动资格，腾讯 Batch 虽有真实提交/轮询/日志/取消证据，但无真实数组或产物拉取测试活动：所有云后端的成熟度标签均保持**原型**。

### 云后端 profile 键 {#cloud-backend-profile-keys}

共享 `[cluster]` 键在云后端上具有后端特定含义，如同 `partition` 在 HPC 后端上表示调度器分区：

| 后端 | `partition` | `account` | 环境参数 |
|---|---|---|---|
| `aws-batch` | `SubmitJob.jobQueue`（默认 `oxoflow-queue`） | `SubmitJob.jobDefinition`（默认 `oxoflow-job-def`） | 任务定义必须携带 `OXO_FLOW_SENSITIVE_<n>` 名称（`containerProperties.secrets` 或 `environment`）；SubmitJob 没有 secrets 字段 |
| `gcp-batch` | `--location`（区域，例如 `us-central1`） | — | `OXO_FLOW_SECRET_REFS` 将路由名称映射到 `taskSpec.environment.secretVariables` |
| `tencent-batch` | `Placement.Zone`（**必填**，例如 `ap-shanghai-5`；`tccli --region` 由它推导） | Batch 节点启动的 CVM `ImageId`（**必填**；使用 `tccli cvm DescribeImages` 列出） | `TENCENTBATCH_INSTANCE_TYPE`（默认 `S5.MEDIUM4`）、`TENCENTBATCH_ENV_ID`（指定预创建计算环境，而非内联匿名环境） |

当云 CLI 需要某个值来解析裸任务 ID 时，`cluster status` / `cluster cancel` 通过 `--queue` 接收相同值（GCP 位置、腾讯可用区）。AWS Batch 原始列表将其用作 `list-jobs --job-queue` 选择器，未指定时回退到提交默认值。GCP/腾讯上的 `cluster logs` 因相同原因接收 `--queue`；AWS 从 AWS 配置读取区域。

云计算节点不与提交主机共享文件系统。没有 `[cluster.volume]` 的云规则在供应商代理的默认目录中运行（引擎会放弃提交主机 `cd` 门禁，而不是因路径缺失失败）；文件输入和输出仍需共享挂载。请声明 `[cluster.volume]`，其 `volume_root` 包含运行工作目录，`mount_root` 是计算节点挂载卷的路径——渲染命令会重写到该路径。`volume_root` 必须是提交主机对 Pod 所接收**同一卷**的挂载点（对于 NFS 导出，即导出根目录），且运行工作目录必须已存在于那里：引擎不会创建它。提交主机未挂载的 PVC 仍可运行规则（Pod 写入 claim），但提交主机无法读取这些输出。云**数组**任务要求此声明：其逐索引 `cmd.N.sh` 文件会在每个节点上从命令目录读取，不会上传给供应商，因此没有共享卷的数组会在提交前被拒绝。

---

## Kubernetes 上的容器环境 {#container-environments-on-kubernetes}

规则的**容器环境成为 Pod 镜像**，而不是折入命令的本地容器运行时：

| 声明的环境 | Kubernetes 任务运行方式 | 节点需求 |
|---|---|---|
| `docker = "<image>"` | 镜像模式：Pod `image:` = `<image>`；规则命令直接在其中运行 | 无——不需要 docker CLI 或守护进程套接字 |
| `singularity = "docker://<image>"` | 镜像模式：Pod `image:` = 底层 `<image>` | 无 |
| `singularity = "/shared/x.sif"`（或任何非 `docker://` URI） | 包装器回退：折叠的 `singularity exec …` 在 Pod 中运行 | 无可用环境：基础镜像为 `ubuntu:latest`（无 singularity）；搭配 `docker` 和 `prefer = ["docker", "singularity"]` 使用镜像模式，或将 SIF 烘焙进镜像 |
| `conda` / `mamba` / `pixi` | 包装器回退：折叠包装器在 Pod 中运行 | 同时声明 `docker = "<image with the runtime>"` 和 `prefer = ["conda", "docker"]`（或优先你的包装器）：包装器保留，docker 镜像提供运行时；否则 `ubuntu:latest` 没有 conda |
| `venv` | 包装器回退：`source …/activate` 在 Pod 中运行 | 无可用环境：搭配 `docker` 和 `prefer = ["venv", "docker"]` 提供基础镜像；或将 venv 烘焙进镜像，并优先以 `docker` 声明它 |
| `modules` | 包装器回退：`module load` 在 Pod shell 中运行 | 无可用环境：`modules` + `docker` 会被验证拒绝（E026），且 `ubuntu:latest` 没有模块系统；请在 HPC 上运行 |
| 无环境（`system`） | 无包装器：命令在 `ubuntu:latest` 中运行；标注为 `system` | — |

**Shell 契约。** 镜像模式保留其替代的本地容器包装器的 shell 契约：Pod 启动 `/bin/sh`（始终存在——包括 busybox/alpine 镜像），并通过相同的“有 bash 则用 bash”垫片运行规则文本（镜像有 bash 时用 `bash -c`，否则用 `sh -c`），因此 `[defaults] shell_prelude = "set -euo pipefail"` 和其他 bash 特性在带 bash 的镜像中继续有效。Indexed Job 对每个逐索引命令文件应用相同选择。回退任务保留历史 `/bin/bash -c` 分发器。

**产物中可见的信息。** 每个渲染 Job 都带有说明决策的注解，因此审查清单时无需推断：

```yaml
metadata:
  annotations:
    oxoflow.io/environment-render: image              # or "wrapper-fallback" / "system"
    oxoflow.io/environment-kind: docker               # the backend that supplied it
    oxoflow.io/environment-image: biocontainers/bwa:0.7.17   # image mode only
```

包装器回退还会为每个渲染 Job 记录一条 `WARN`，注明规则和环境类型。命令必须访问节点守护进程的回退任务，可选用 `OXO_FLOW_K8S_DOCKER_SOCKET=1` 回退通道——它将节点的 `/var/run/docker.sock` 挂载进 Pod（权限等同主机 root；仅限受信任的单运维集群）。该通道绝不会附加到镜像渲染规则：该 Pod 无法受益，也绝不能接收套接字。

**强制回退。** `OXO_FLOW_K8S_IMAGE_RENDER=0`（以及 `false`、`no`、`off`）关闭整机镜像渲染：docker 环境规则随后保留折叠的 `docker run` 包装器，与之前完全一致——当规则需要工作目录之外的主机路径或嵌套容器时，请搭配 `OXO_FLOW_K8S_DOCKER_SOCKET=1` 和包含 docker CLI 的镜像。回退保留较早的 `/bin/bash -c` 分发器，因此该镜像必须包含 bash（折叠包装器还需要 docker CLI）。在此 opt-out 下，每 Job 的 WARN 会说明渲染被禁用——而不是不可能渲染。真值保持渲染开启；无法识别的值会警告并保持开启。

**回退现实检查。** 回退 Pod 的基础镜像为 `ubuntu:latest`，除非规则**同时**声明 `docker`，此时回退将其用作 Pod 基础镜像。规则渲染为镜像还是保持回退，遵循解析器选择的后端（issue #1605）：单后端声明无歧义，多后端规则必须列出显式 `prefer = [...]` 顺序（否则验证以 E026 失败）。例如 `environment = { conda = "envs/qc.yaml", docker = "<image with conda>", prefer = ["conda", "docker"] }` 保留 conda 包装器并提供带运行时的基础镜像（可运行）；`prefer = ["docker", "conda"]` 选择 docker 并渲染镜像模式。清单的 `image`/`docker` 决策均从同一选定后端推导（包括运维人员覆盖）；镜像渲染决策不会独立重新选择。清单的 `docker` 选择同样来自该解析结果。`modules` + `docker` 会被验证拒绝。需要带运行时基础镜像的本地 SIF 或 `venv` 应通过 `prefer` 将包装器放在首位；否则将环境烘焙进镜像并声明 `docker = "<image>"`，或在本地/HPC 后端运行规则。对于带运行时基础镜像的 conda 系列规则、选择 opt-out 的 docker 规则（上文），以及自行调用 docker 的 `system` 规则，回退仍然可用。

目前只有 Kubernetes 使用镜像渲染。计划接缝（`ScheduledRule::container_image` + `ExecutorBackend::renders_container_image`）与后端无关，因此 AWS Batch / GCP Batch / 腾讯 Batch 可采用它，而无需重新推导环境。

**镜像仓库镜像源。** 渲染 Job 的 `image:` 字段时应用 `OXO_REGISTRY_MIRRORS`（见[中国网络镜像源](../reference/china-mirrors.md)）。注解和检查点记录保留工作流声明的规范，因此在镜像源主机上身份不会改变。

**来源证明。** 集群路径在运行检查点（`cluster_images`）中记录每条计划规则的镜像身份，`oxo-flow provenance verify` 会打印它：渲染的 `image:` 引用、工作流声明规范，以及**仅在提交主机本地 docker 守护进程能够离线报告时**才提供镜像摘要。缺少摘要时会如实报告（"digest not resolved on the submit host"）——它不能证明计算节点拉取了哪个镜像。回退条目注明 `wrapper-fallback` 并给出 Pod 基础镜像；不声称具有镜像身份。

**限制。** 在镜像模式下，Pod 只能看到运行工作目录（或 `[cluster.volume]` 挂载）。本地 docker 后端会绑定挂载的该树之外绝对主机路径不会挂载——请将参考数据放到共享卷上，或使用 `OXO_FLOW_K8S_IMAGE_RENDER=0` + `OXO_FLOW_K8S_DOCKER_SOCKET=1` 强制包装器回退。配置的 `[engine] tmp_dir` / `OXO_FLOW_TMPDIR` 会像其他后端一样导出到 Pod 命令，因此它必须指向 Pod 可见目录（放在工作目录或共享卷下）。镜像模式 Pod 以镜像默认用户运行——多数现成镜像为 root——且不渲染 `securityContext`，因此它们在 `hostPath` 工作目录创建的文件在提交主机上归 root 所有（本地 docker 包装器则以调用 uid 运行）。当主机所有权重要时，请使用 `USER` 与运行 uid 匹配的镜像、具有合适所有权/权限的 `pvc`/`nfs` 卷，或回退路径。自动将 conda/pixi 环境构建进镜像不在范围内；请显式烘焙镜像并声明为 `docker = …`。

---

## 声明资源 {#declaring-resources}

按规则设置资源需求：

```toml
[[rules]]
name = "align"
input = ["{sample}_R1.fastq.gz"]
output = ["aligned/{sample}.bam"]
environment = { singularity = "docker://biocontainers/bwa:0.7.17" }
shell = "bwa mem -t {threads} ref.fa {input} | samtools sort -o {output}"

[rules.resources]
threads = 16
memory = "32G"
time_limit = "24h"
```

> **关于 `gpu` 的注意：** `gpu = 0` 表示“无 GPU”——引擎会完全省略 GPU 指令，如同该字段不存在。只在需要至少一个 GPU 时才声明（`gpu = 1` 或更高）。

### 资源字段 {#resource-fields}

| 字段 | 类型 | 示例 | 说明 |
|---|---|---|---|
| `threads` | Integer | `16` | CPU 核心数 |
| `memory` | String | `"32G"` | RAM 分配 |
| `gpu` | Integer | `1` | GPU 数量（简单计数） |
| `gpu_spec` | Table | See below | 详细 GPU 规范 |
| `disk` | String | `"100G"` | 本地磁盘空间——**仅本地警告**，绝不作为调度器指令发出 |
| `time_limit` | String | `"24h"` | 实际耗时限制 |

### 内存与实际耗时约定 {#memory-and-walltime-conventions}

全引擎共用一个解析器读取 `memory` 和 `disk`，因此 `dry-run`/`run` 资源输出中的值就是调度器获得的值：

- **裸数字表示兆字节**（`memory = "4096"` = 4 GB）——在所有后端上均如此。LSF 自身默认单位为 KB，因此 oxo-flow 将解析值 ×1024，并向 `-M` / `rusage[mem=…]` 提交显式 KB 数值；同一配置不会在本地调度 4 GB 而在集群上调度 4 MB。
- 接受的形式：裸数字，或单字母 `K`/`M`/`G`/`T` 后缀（`"4096"`、`"8G"`、`"16384M"`、`"1T"`）。小数（`"16.5G"`）和多字母后缀（`"4096MB"`、`"2GB"`）数值在全引擎范围内无法解析，会在**验证时拒绝**——适用 `check` 的相同 [E004](../reference/glossary.md#diagnostic-codes) 诊断规则，因此能加载的配置就是资源池、配额和所有调度器渲染均一致的配置。由于 PBS `mem=` 和 SGE `h_vmem=` 默认使用各自单位（字/字节），这两个后端收到带**显式单位**的数值（`mem=8192mb`、`h_vmem=16384M`）；SLURM 的 `--mem` 和 LSF 转换后的 KB 数值无需帮助（其默认单位匹配或已转换）。
- `time_limit` 接受后缀形式 `90s`、`30m`、`24h`、`2d`，以及调度器风格的冒号形式 `01:00:00`、`24:00:00`、`1-06:00:00`——本地执行器和所有后端共用一个解析器，因此同一值在任何地方含义相同。裸数字（`"1500"`）会在**验证时拒绝**：秒和 LSF 分钟之间存在歧义——请写 `"1500s"` 或 `"25m"`。
- **存在但无法解析的**实际耗时绝不会被静默替换为默认值：每个后端都会原样渲染它（日志中给出警告），让调度器明确拒绝脚本，而不是让长时间任务在隐藏的 1 小时限制下被终止。本地执行器记录警告并回退到全局超时。

### GPU 规范 {#gpu-specification}

基本 GPU 请求使用 `gpu` 字段：

```toml
[rules.resources]
gpu = 2  # Request 2 GPUs
```

高级 GPU 配置使用 `gpu_spec`：

```toml
[rules.resources.gpu_spec]
count = 2
model = "a100"       # GPU model (optional — SLURM only)
memory_gb = 40       # Per-GPU memory in GB (optional — SLURM only)
```

`count` 在 SLURM、PBS、SGE、Kubernetes 和 AWS Batch 上映射；`model` 和 `memory_gb` 仅影响 SLURM 指令。声明优先级各不相同：SLURM/PBS/SGE 在表存在时读取 `gpu_spec`（回退到 `gpu`），Kubernetes/AWS Batch 在存在时读取 `gpu`（回退到 `gpu_spec.count`），LSF 只读取 `resources.gpu`——仅含 `gpu_spec` 的规则会在提交时警告，且不渲染 `-gpu` 指令。

不同调度器处理 GPU 请求的方式不同：

| 调度器 | GPU 指令 | 说明 |
|---|---|---|
| **SLURM** | `--gres=gpu:2` 或 `--gres=gpu:a100:2:40g` | 完整支持型号和内存规范；`gpu_spec` 优先 |
| **PBS** | `gpu=2` | 仅基本计数；型号选择因站点而异；`gpu_spec` 优先 |
| **SGE** | `-l gpu=2` | 仅基本计数；需要队列配置；`gpu_spec` 优先 |
| **LSF** | `-gpu "num=2"` | 只读取 `resources.gpu`；仅 `gpu_spec` 会警告且不渲染指令（带引号的 `num=` run-options 字符串） |
| **Kubernetes** | `nvidia.com/gpu: "2"` 容器限制 | `resources.gpu` 优先于 `gpu_spec.count`；集群需要 NVIDIA 设备插件 |
| **AWS Batch** | `resourceRequirements: [{type: "GPU", value: "2"}]` | `resources.gpu` 优先于 `gpu_spec.count`；计算环境必须提供 GPU 实例 |
| **GCP Batch** | *不映射* | GPU 通过任务分配策略附加（加速器数量 + GPU 驱动安装），而非任务负载——属于运维基础设施 |
| **腾讯 Batch** | *不映射* | Batch API（2017-03-12）没有 GPU 字段；为计算环境选择 GPU CVM 实例类型（`TENCENTBATCH_INSTANCE_TYPE`，例如 `GN7.2XLARGE32`）。规则声明 GPU 需求时提交会警告 |

GPU 声明不是本地调度约束：没有集群 profile 的 `run` 将 `gpu`/`gpu_spec` 视为元数据（本地执行器在规则开始时警告，`lint` 报告建议性 `W044`）。本地串行化请使用 `[resource_groups]` + `resources.groups`，或使用 `--profile` 运行以发出上述指令。

---

## SLURM 示例 {#slurm-example}

oxo-flow 自动生成 SLURM 任务脚本。对于上述 `align` 规则和样本组 `batch = ["S1", "S2", "S3"]`，第一个实例生成的脚本为：

```bash
#!/bin/bash
#SBATCH --chdir=/abs/path/to/workdir
#SBATCH --job-name=align_batch_S1
#SBATCH --cpus-per-task=16
#SBATCH --mem=32G
#SBATCH --time=1-00:00:00
#SBATCH --output=logs/align_batch_S1.out
#SBATCH --error=logs/align_batch_S1.err

set -e

mkdir -p logs
apptainer exec --bind /abs/path/to/workdir:/abs/path/to/workdir docker://biocontainers/bwa:0.7.17 sh -c 'if command -v bash >/dev/null 2>&1; then exec bash -c "$1"; else exec sh -c "$1"; fi' sh 'bwa mem -t 16 ref.fa S1_R1.fastq.gz | samtools sort -o aligned/S1.bam'
```

注意：每个**规则实例**生成一个脚本。通配符在写入脚本前展开，与 `run` 完全一致，因此 3 样本 scatter 会生成 `align_batch_S1.sh`、`align_batch_S2.sh` 和 `align_batch_S3.sh`，各自包含具体路径。实例名称与 `dry-run` 计划一致，因此脚本可按名称映射回计划规则。末尾的 `sh -c '…' sh '<command>'` 是[环境包装](#environment-wrapping)所述的 bash 垫片，当 apptainer 不存在时会替换为 `singularity`。

注意每个脚本顶部的工作目录固定（`--chdir` / `cd` / `-wd` / `-cwd`）：没有它，SLURM 会在提交目录启动任务，PBS 在 `$HOME` 启动，SGE 在队列配置目录启动，因此规则的相对输出路径会静默落到运行目录之外。当规则声明 `log` 路径时，每个实例脚本还会在规则命令前为展开日志文件的父目录运行 `mkdir -p`（例如 `mkdir -p 'logs/samtools'`），与本地执行器一致——因此嵌套 `{log}` 路径无需在提交主机手动预建。没有 `log` 路径的规则保持脚本主体不变。下文示例展示各后端的固定方式。

---

## PBS 示例 {#pbs-example}

```bash
#!/bin/bash
#PBS -N align_batch_S1
#PBS -l nodes=1:ppn=16,mem=32768mb,walltime=1-00:00:00
#PBS -o logs/align_batch_S1.out
#PBS -e logs/align_batch_S1.err
cd /abs/path/to/workdir || exit 1

set -e

mkdir -p logs
apptainer exec --bind /abs/path/to/workdir:/abs/path/to/workdir docker://biocontainers/bwa:0.7.17 sh -c 'if command -v bash >/dev/null 2>&1; then exec bash -c "$1"; else exec sh -c "$1"; fi' sh 'bwa mem -t 16 ref.fa S1_R1.fastq.gz | samtools sort -o aligned/S1.bam'
```

---

## SGE 示例 {#sge-example}

```bash
#!/bin/bash
#$ -wd /abs/path/to/workdir
#$ -N align_batch_S1
#$ -pe smp 16
#$ -l h_vmem=32768M
#$ -l h_rt=1-00:00:00
#$ -o logs/align_batch_S1.out
#$ -e logs/align_batch_S1.err

set -e

mkdir -p logs
apptainer exec --bind /abs/path/to/workdir:/abs/path/to/workdir docker://biocontainers/bwa:0.7.17 sh -c 'if command -v bash >/dev/null 2>&1; then exec bash -c "$1"; else exec sh -c "$1"; fi' sh 'bwa mem -t 16 ref.fa S1_R1.fastq.gz | samtools sort -o aligned/S1.bam'
```

---

## LSF 示例 {#lsf-example}

```bash
#!/bin/bash
#BSUB -cwd /abs/path/to/workdir
#BSUB -J align_batch_S1
#BSUB -n 16
#BSUB -R 'rusage[mem=33554432] span[hosts=1]'
#BSUB -M 33554432
#BSUB -W 24:00
#BSUB -o logs/align_batch_S1.out
#BSUB -e logs/align_batch_S1.err

set -e

mkdir -p logs
apptainer exec --bind /abs/path/to/workdir:/abs/path/to/workdir docker://biocontainers/bwa:0.7.17 sh -c 'if command -v bash >/dev/null 2>&1; then exec bash -c "$1"; else exec sh -c "$1"; fi' sh 'bwa mem -t 16 ref.fa S1_R1.fastq.gz | samtools sort -o aligned/S1.bam'
```

内存数值为显式 KB，`span[hosts=1]` 位于 `-R` 字符串中——两者为何以这种方式发出，在[集群命令的 LSF 脚本部分](../commands/cluster.md#lsf-script)中统一说明。`-W 24:00` 是规则 `time_limit = "24h"` 的解析形式——LSF 接受 `[HH:]MM`。这里也显式固定工作目录：生成脚本带有 `#BSUB -cwd`，与其他后端相同的固定目录指令。

---

## 环境包装 {#environment-wrapping}

生成集群脚本时，oxo-flow 自动通过环境解析器包装命令（无环境的规则直接运行命令）。此表是各后端包装形式的唯一来源——其他页面链接到这里，而不是重复描述：

| 后端 | 包装 |
|---|---|
| Conda | `conda run --no-capture-output -n <env> bash -c 'export PATH="$CONDA_PREFIX/bin:$PATH"; <command>'` |
| Mamba | `<mamba\|micromamba\|conda> run -n <env> bash -c 'export PATH="$CONDA_PREFIX/bin:$PATH"; <command>'`（检测到的二进制为 conda 时添加 `--no-capture-output`） |
| Docker | `docker run --rm --user $(id -u):$(id -g) -v <workdir>:<workdir> -w <workdir> <image> sh -c '<shim>' sh '<command>'` |
| Singularity / Apptainer | `<apptainer\|singularity> exec --bind <workdir>:<workdir> <image> sh -c '<shim>' sh '<command>'` |
| Pixi | `pixi run --manifest-path <pixi.toml> bash -c '<command>'` |
| Venv | `source <venv>/bin/activate && <command>` |
| Modules | 模块初始化块，然后 `module load <mod1> <mod2> && <command>`（声明名称由 `env check`/run 预检/引导在本地主机验证；任务脚本在计算节点加载它们） |

有三个细节值得了解：

- **容器路径为绝对路径。** `docker -v` 和 `singularity --bind` 拒绝相对源路径，且调度器可能从任意目录启动任务，因此 oxo-flow 渲染解析后的工作目录。规则命令交给容器内垫片——`if command -v bash >/dev/null 2>&1; then exec bash -c "$1"; else exec sh -c "$1"; fi`——因为镜像的入口 shell 先运行，而多行或使用 `pipefail` 的脚本需要 bash，并非每个镜像都自带 bash。
- **工作目录之外的路径以只读方式绑定（Docker 后端）。** 位于共享文件系统其他位置的 `[config]` 参考基因组或索引会自动追加到 Docker 挂载列表（`-v /data/ref:/data/ref:ro`），使规则能从容器内读取。Singularity/Apptainer 后端不添加这些挂载——如果站点需要，请将输入放在工作目录内或自行包装命令。（没有 `[cluster.container]` 子表：`[cluster]` profile 配置块接受以下十二个键——`account`、`backend`、`environment_prefer`、`extra_args`、`max_array_size`、`max_submitted`、`partition`、`placement`、`poll_interval`、`singularity_sifs`、`volume`、`walltime`。）
- **同时安装 `apptainer` 和 `singularity` 时优先使用 `apptainer`**，因此重命名二进制的集群无需配置即可继续工作。

### 环境示例 {#environment-examples}

**用于深度学习的 Conda + GPU：**

```toml
[[rules]]
name = "train_model"
input = ["data/train.h5"]
output = ["models/trained.pt"]
environment = { conda = "envs/pytorch.yaml" }
shell = "python train.py --input {input} --output {output}"

[rules.resources]
threads = 8
memory = "64G"
gpu = 2
time_limit = "24h"
```

`gpu` 字段只控制**调度器分配**（例如 `#SBATCH --gres=gpu:2`）——不存在 `{resources.gpu}` shell 占位符。

**Singularity（HPC 常见）：**

```toml
[[rules]]
name = "variant_call"
input = ["aligned/{sample}.bam"]
output = ["variants/{sample}.vcf"]
environment = { singularity = "docker://broadinstitute/gatk:4.4.0.0" }
shell = "gatk HaplotypeCaller -I {input} -O {output}"

[rules.resources]
threads = 16
memory = "32G"
```

在基于文件的 HPC 调度器（SLURM、PBS、SGE、LSF）上，singularity pull URI 会在写入或提交任何任务脚本前于**提交主机**解析：引擎以感知镜像源的方式拉取它（`OXO_REGISTRY_MIRRORS`，与本地拉取使用相同重写）到 `<env-cache>/<derived>.sif`——环境缓存默认为 `<workdir>/.oxo-flow/env-cache`，可通过 `run --cache-dir` 覆盖——接受其中已存在的 SIF（预暂存），并将 `singularity exec '<resolved-sif>'` 渲染到任务脚本，使计算节点无需访问镜像仓库。环境缓存目录和映射 SIF 路径必须位于与计算节点共享的文件系统上（任务在该处执行渲染路径）。拉取的 SIF 带有 `.source.json` 伴随文件，记录声明 URI、大小和 SHA-256：缓存命中会对每个唯一 SIF/规范在每次提交时验证一次，没有伴随文件的预暂存 SIF 会被接受，不一致则失败关闭。一次提交中不同声明 URI 解析到同一 SIF 路径——包括映射路径与缓存派生路径并存——会失败关闭；映射目标由运维人员显式指定，不做来源记录验证，更改映射不会使已完成规则失效（请删除陈旧缓存条目，或使用不同路径/映射）。当标签可变性重要时，优先使用摘要固定 URI（`docker://repo/image@sha256:...`）。对于气隙站点，`[cluster.singularity_sifs]` 将工作流声明的 pull URI 映射到与计算节点共享文件系统上的绝对预暂存 SIF：

```toml
[cluster.singularity_sifs]
"docker://broadinstitute/gatk:4.4.0.0" = "/shared/sifs/gatk_4.4.0.0.sif"
```

本地 SIF 路径会在提交时检查是否存在于提交主机；任何解析失败都会在提交前中止（失败关闭）。`cluster submit` 从工作流自身的 `[cluster]` 表读取 `[cluster.singularity_sifs]`，`--singularity-sif URI=PATH`（可重复）从命令行提供或覆盖条目。Kubernetes 将容器环境渲染为 Pod 镜像（#1388）；云批处理后端不变。

每条规则只应用**一个**后端，因此在同一规则中组合例如 `singularity` 和 `modules` 会被直接拒绝（模块加载会被静默丢弃）——仅模块设置请使用下文基于模块的示例。

**Pixi 可复现环境：**

```toml
[[rules]]
name = "qc_check"
input = ["{sample}.fastq.gz"]
output = ["qc/{sample}_fastqc.html"]
environment = { pixi = "envs/pixi.toml" }  # the manifest FILE, not an env name
shell = "fastqc -t {threads} -o qc/ {input}"

[rules.resources]
threads = 4
```

**纯模块环境（传统 HPC）：**

```toml
[[rules]]
name = "align"
input = ["reads/{sample}.fq"]
output = ["aligned/{sample}.bam"]
environment = { modules = ["bwa/0.7.17", "samtools/1.17", "gcc/11"] }
shell = "bwa mem -t {threads} ref.fa {input} | samtools sort -o {output}"

[rules.resources]
threads = 32
memory = "64G"
```

!!! tip "在集群节点上预构建环境"
    提交任务前，确保所有集群节点都能使用你的 conda 环境、docker 镜像或 singularity 容器。环境已预构建时使用 `--skip-env-setup`。在集群路径上，规则环境在每个任务脚本内的计算节点上准备；例外是 singularity pull URI，除非设置 `--skip-env-setup`，否则会在提交主机解析到环境缓存。`--skip-env-setup` 禁用这些提交主机拉取——环境缓存中缺失的 singularity pull URI 必须预暂存或通过 `[cluster.singularity_sifs]` 映射，否则会在任何任务提交前失败。两条路径都会在提交主机准备 `[[references]]` 声明的参考构建环境。声明的 HPC 模块名称由 `env check` 和本地 `run` 预检/引导在执行主机上解析；`cluster submit` 不查询计算节点模块路径，因此请在代表性节点上用 `oxo-flow env check` 验证站点模块名称。

---

## 资源强制执行 {#resource-enforcement}

### 本地执行 {#local-execution}

本地运行（`oxo-flow run`）时，会强制执行资源约束：

- **检查**：执行前验证资源可用
- **预留**：任务启动前预留资源
- **释放**：完成（或失败/超时）后释放资源

```bash
# Limit to 16 threads and 32GB memory for local execution
oxo-flow run pipeline.oxoflow --max-threads 16 --max-memory 32768
```

### 集群执行 {#cluster-execution}

在集群上，调度器根据生成的指令强制资源。oxo-flow 在集群执行期间不管理资源——由调度器负责。

---

## 最佳实践 {#best-practices}

!!! tip "在集群上使用 Singularity"
    多数 HPC 集群不允许 Docker。请改用 Singularity——指定 `singularity = "docker://..."`，oxo-flow 会在提交任务前于提交主机将 URI 解析为本地 SIF（见[环境包装](#environment-wrapping)）。

!!! tip "设置合理的耗时上限"
    宽松的实际耗时限制可防止任务过早终止，但可能降低调度优先级。请先对任务进行性能分析。

!!! note "集群路径的失败处理"
    集群路径支持 `--keep-going` / `-k`。默认情况下，`required = true` 规则失败会取消每个在途任务（`scancel`/`qdel`/`bkill`）；当任何元素可能仍存活时（盲结算的未知元素，或仍在途的兄弟元素），失败规则自身的数组基础任务也会取消，因此失败数组的排队兄弟元素会被取消。所有元素在同一轮结算为已知终止状态的数组不会再次取消，同一轮多个元素失败只会对基础任务调用一次 scancel。不会分发后续提交波次：仍排在 `max_submitted` 之后的独立规则绝不会提交。运行以非零状态退出。当停止导致规则未运行时，终止错误会指出最初失败的规则，且**仅在计费存储报告时**给出其调度器退出码；当没有规则保持待处理时（例如失败规则的依赖者已记录为阻塞，且每个规则都已终止），驱动根据已结算记录结束，CLI 以通用 `workflow
    execution failed` 错误退出。两种情况下，`--json` 摘要都会报告已结算计数，并触发 `workflow_failed` webhook。集群路径使用与本地执行器相同的计数契约：阻塞依赖者计入 `results.blocked` 并镜像到其主要桶（上游失败阻塞镜像到 `skipped`；跳过可选链的 `failed` 镜像是本地执行器契约，因为 `run --profile` 不评估 `optional_inputs_missing`），供人阅读的摘要列出 `Failed rules:` 和 `Blocked rules (did not run):`。运行时 `when`-false 跳过只计入 `skipped` 并释放其依赖者；中断（Ctrl-C / SIGTERM / SIGHUP）报告信号到达前已结算规则与中断在途规则的真实计数（绝不为零），并以 `128 + signum` 退出，使用相同计数器触发 `on_error`。该计数中的已结算记录包括阻塞依赖者和无 shell 跳过，因此它们不会从中断、成本预算停止或驱动错误摘要中消失；成本预算停止和驱动内部错误也会打印 `Failed rules:` / `Blocked rules (did not run):` 列表和计数行，并发出终止 `--json` 文档（及 webhook），其中包含这些计数（`status: "failed"`，成本预算停止则为 `cost_budget_exceeded`）。被驱动快速失败中止连带取消的兄弟规则为**未完成，而非失败**（issue #498/#1655）：它在 `jobs/<rule>/status.json` 中记录终止 `CANCELLED` 状态，运行记录不计入 `failed_rules`、`results.failed` 和 `Failed rules:` 列表——只计算触发失败的规则，与本地中止一致。调度器侧取消或 `when` 门禁取消仍算失败。使用 `-k` 时，失败仍会被记录且运行仍失败，但在途任务会运行完成，驱动继续分发就绪独立实例直到队列耗尽；失败规则的依赖者保持阻塞（绝不提交）。中断（Ctrl-C / SIGTERM / SIGHUP）和驱动内部错误无论 `-k` 如何都会取消每个在途任务。`required = false` 失败在两种模式下都不会取消——当失败应使退出码保持 0 时，将可挽救步骤标记为 `required = false`（尽力而为 QC、可选每样本阶段）：失败会被记录，运行以 0 退出并列出失败项，使用 `resume`（接收检查点路径的独立命令）或 `run
    --resume-failed` 重新运行会重新排队失败项。

!!! note "提交失败的语义"
    调度器已接受的任务绝不会被静默丢弃。一旦 `sbatch`/`qsub`/`bsub` 风格提交返回任务 ID，驱动会先在内存中注册任务，然后写入本地记录（`jobs/<rule>/job.id`、`status.json`，数组还包括 `index.json`）。如果任何写入失败——磁盘已满、权限问题、文件位置是目录——驱动会取消每个已接受调度任务，并在错误中指出调度器 ID 而失败。当无法确认取消本身时，错误会明确说明（`failed to cancel N scheduler job(s) — they may still be running: <ids>`），绝不会将这些任务报告为已取消；重新运行前请手动取消。数组提交遵循相同规则：元素在记账写入前注册，注册失败会通过基础 ID 取消整个数组。

    有一个窗口超出引擎控制范围：调度器接受任务但没有输出可解析 ID，此时没有可取消的句柄。运行会失败，错误中引用调度器自身输出，以便手动定位并停止任务。

!!! note "中止的在途兄弟任务为未完成，而非失败"
    运行中止时，仍在途的规则会被终止并记录为**未完成**（既非完成也非失败）——`resume` 会从其检查点重新运行它们，因此不会静默信任被终止任务的输出。快速失败连带取消在本地和集群路径上都不计入 `failed_rules`、JSON 失败计数和 `Failed rules:` 列表。由 SIGINT/SIGTERM/SIGHUP 停止的运行以 `128 + signum`（130/143/129）退出，`--json` 报告状态 `"failed"`，即使每个中断规则都是 `required = false`——中断绝不会被报告为完成运行，其摘要带有真实的已结算加中断计数，而不是零。

    未接收信号即死亡的驱动（崩溃、OOM）会让已接受任务继续在调度器下运行。检查点记录其任务 ID，因此 `oxo-flow resume <checkpoint>`（带 `--profile <NAME>`，或检查点记录的 profile）会轮询至终止，并采用已验证成功结果，而不是重新运行；`resume --abandon-jobs` 会先取消它们。没有可用 profile 时，恢复会失败关闭，而不是重复计算。普通 `run` 不进行对账——见[resume](../commands/resume.md#cluster-runs-re-attach-or-abandon)。

!!! note "云任务看到的环境"
    云任务（Kubernetes、AWS Batch、GCP Batch、腾讯 Batch）绝不会继承提交主机环境。生成的清单/规范携带渲染规则命令（敏感值被路由时，还包含引用运维人员 Secret 的 `secretKeyRef` 环境块），因此任务进程看到容器镜像自身的 `ENV`（GCP Batch 脚本可执行文件则为 VM 镜像环境），加上引擎放入命令的内容：规则声明的 `envvars`（渲染为 `export K='V'`）和敏感 `sensitive = true` 值的 `OXO_FLOW_SENSITIVE_<n>` 引用。提交 shell 的环境变量——API 令牌、云凭据、代理设置——绝不会转发，每个后端的回归测试都固定此边界。若要将主机侧值传到计算侧，请在 `envvars` 中声明，或通过后端秘密通道交付；`OXO_FLOW_ENV_PASSTHROUGH` 不适用于云任务，因为没有可重新纳入的环境。HPC 任务脚本（SLURM/PBS/SGE/LSF）不同：它们确实在由调度器根据提交环境播种的节点上运行 shell，因此应用 [run 参考](../commands/run.md#hpc-cluster-submissions)和[工作流格式](../reference/workflow-format.md#environment-specification)所述的 `env -i` 允许列表。

!!! warning "云后端上的 `sensitive = true` 值需要运维侧 Secret"
    云运行（`[cluster] backend = "kubernetes"`、`"aws-batch"`、`"gcp-batch"` 或 `"tencent-batch"` 的 `run --profile <NAME>`，以及相同后端的 `cluster submit -b`）会在生成清单前，将每个 `sensitive = true` 配置值移出任务主体：主体只携带 `OXO_FLOW_SENSITIVE_<n>` 引用。名称按值长度从长到短分配（然后按字典序；少于 4 个字符的值保留在命令行），所有规则和数组元素使用相同名称。请通过后端自身秘密通道提供值——名为 `oxoflow-secrets` 的 Kubernetes Secret（每个变量名一个键）、AWS Batch 任务定义的 `containerProperties.secrets`，或 GCP Batch `taskSpec.environment.secretVariables`（引擎会发出这些条目；使用 `OXO_FLOW_SECRET_REFS` 将每个名称指向 Secret Manager 路径，这是一个 `NAME=REFERENCE` 映射——见[工作流格式：`[config]`](../reference/workflow-format.md#config-configuration-variables)）——腾讯 Batch 的 `Task.EnvVars` 仅支持明文（没有提交时秘密引用字段），因此请在 CVM 镜像或任务环境中自行映射名称——否则引用展开为空，规则失败。
    HPC 调度器脚本（SLURM/PBS/SGE/LSF）以相同方式路由：驱动在运行旁写入权限为 `0o600` 的私有环境文件，仅包含每条规则使用的引用，生成脚本在 `env -i` 包装器内 source 它，因此调度器可见脚本主体只携带 `$OXO_FLOW_SENSITIVE_<n>`，绝不携带值。

!!! tip "检查资源可用性"
    提交前使用 `sinfo`（SLURM）、`pbsnodes`（PBS）或 `qhost`（SGE）验证可用资源。

!!! tip "缓存环境设置"
    使用 `--cache-dir` 跨运行持久化环境设置状态，以加快启动。

---

## 浏览器集群监控 {#browser-based-cluster-monitoring}

Web UI 也可以在没有终端的情况下驱动集群执行：在**集群**页面（或平台配置文件的 `[[clusters]]` 部分）注册 SSH 集群连接，然后在运行对话框中选择*在集群上执行*。工作目录会暂存到远程主机，`oxo-flow run` 以脱离终端方式启动，结果拉回后，日志/文件/报告视图与本地运行完全相同。远程主机需要在 `PATH` 上提供 `oxo-flow` CLI、`tar` 和非交互 SSH 访问（密钥认证、`BatchMode`）。

!!! warning "运行完成前验证拉取的结果"
    拉取结果流由 oxo-flow 自身的归档读取器解析，而不是主机 `tar`。路径为绝对路径或包含 `..` 的成员、目标为绝对路径或包含任何 `..` 组件的符号链接或硬链接（即使它在词法上会“抵消”——它仍可能通过符号链接路径段逃逸；提取目标仅创建为空目录或来自普通文件，因此不会遍历已有符号链接），或文件/目录/链接之外的成员类型，都会拒绝整个提取并使运行失败，同时指出违规成员——本地工作目录之外不会写入任何内容。提取后，每个成员都会在磁盘上重新检查。包装器在结果树**之后**向流追加运行特定完成记录，因此提前结束的传输无法携带它：截断拉取会使运行失败，而不是将部分树报告为完整，同时还要求 `execution.log` 和 `.exit-code`。失败会记录在运行的 `artifacts_incomplete` 注释中，运行**绝不会**报告为 `completed`。除传输检查外，拉取工作目录在最终完成前还会对照引擎自身记录验证：每条已完成规则的每个声明输出都必须存在（包括通配符 / `output_pattern` 扇出，使用与本地运行循环相同的 oracle），且当运行记录校验和时（`--provenance`、集群 `--provenance` 或规则级 `checksum =`），每个产物都会重新哈希——变化的文件为 `modified`，记录摘要证明有内容的零字节文件为 `truncated`，不存在的文件为 `missing`。仅出现在声明输出旁的文件会为审计轨迹报告为 `extra`，但不会使完成失败（工具会合法写入 `.bai` 等伴随文件），引擎已清理的 `temporary = true` 输出报告为 `cleaned`，绝不会是 missing。结构化报告存储在运行的 `artifacts_incomplete` 注释中。远程非零退出始终使运行失败。故意保留指向工作目录之外符号链接的结果树（例如外部根目录的 `OXO_FLOW_ENV_STORE` 链接，或任何包含 `..` 的链接目标）会被拒绝——拉取结果必须自包含。被拒绝的链接成员会指出源路径、目标、策略和修复方法；见下文[符号链接输出策略](#symlink-outputs-policy)。

### 符号链接输出策略 {#symlink-outputs-policy}

本地执行与 Web/集群执行有意对符号链接采取不同处理。通过本地验证的工作流，如果声明了逃逸符号链接输出，仍可能在 Web 远程拉取中失败（常见形式是参考输出 `refs/BismarkIndex/reference.fa` 创建为指向 `{config.fasta}` 的绝对符号链接）：

| 入口 | 绝对目标 | 包含 `..` 的目标 | 树内相对目标（无 `..`） |
|---|---|---|---|
| 本地 CLI / Slurm 输出验证（`validate_outputs`、输出清单） | 跟随——通过 | 跟随——通过 | 跟随——通过 |
| 打包提取、`oxo-flow pull`、Web 远程结果拉取 | **拒绝**——整个提取失败 | **拒绝**——整个提取失败 | 接受——符号链接原样提取 |
| Web 文件服务/目录 zip（`GET /api/runs/{id}/files`） | **绝不跟随**——`415 NOT_REGULAR_FILE` | **绝不跟随**——`415 NOT_REGULAR_FILE` | **绝不跟随**——拒绝；zip 遍历器跳过符号链接条目 |

“树内相对”指没有 `/` 根且不含 `..` 组件的词法目标，例如 `refs/link.fa -> data/link.fa`。归档链接验证是语法性的：对于任何传输树，目标必须为空或仅包含普通文件，因此无法遍历已有符号链接；绝对和 `..` 链接目标始终被拒绝。悬空符号链接绝不是通过：本地验证将其报告为缺失的声明输出（W046 措辞会明确说明，而不是声称符号链接通过）。

引擎会在能够决策时尽早呈现此策略，同时不会假装预先知道新运行在运行时创建的链接：

- `validate`（stderr 和 JSON `warnings[]`）、`lint`（提供工作流目录时；JSON `diagnostics`）和 `dry-run`（stderr `Output symlink warnings:` 块及增量 JSON `output_symlink_warnings[]`）会检查工作流/工作目录基础下已存在的具体声明输出路径，当其中一个是绝对/`..` 符号链接时，以 [`W046`](../reference/glossary.md#diagnostic-codes) 警告。提供 `base_dir` 时，Web `POST /api/pipelines/validate` 在 `warnings[]` 中报告相同警告。检查限于词法包含且没有中间符号链接遍历的路径；绝对和 `..` 声明输出路径不做 W046 检查，而按各入口留给格式诊断：`lint` 对绝对输出报告 W017，对 `..` 输出报告 E009；`validate` 对 `..` 报告 E009（`validate` 不呈现绝对输出的 W017）；`dry-run` 两者均不发出，既不报告 E009 也不报告 W017。`validate`/`lint` 跳过通配符和 `output_pattern` 模板（例如 `results/{sample}.bam`；展开成功时 `dry-run` 检查计划展开后的具体实例），所有预检入口跳过 `scratch = true` 规则（相对输出锚定到运行时临时目录）。新运行的符号链接尚不存在，因此不会在规则执行前编造警告。
- 输出验证在规则完成后立即警告 `W046`（复用最新输出时也如此），覆盖本地执行器、集群计划复用（检查点完成/新跳过）、集群结算和集群采用路径。悬空符号链接仍会使本地验证失败，如同缺失声明输出；警告会说明这一点，而不是声称所有符号链接都通过。
- 传输边界失败关闭：提取会在拉取错误中指出违规成员、目标、策略和修复方法（持久化于 `artifacts_incomplete`），Web 文件 API 在结构化错误和建议中采用相同策略拒绝符号链接路径。

要使工作流在本地、Slurm、Web 远程和 Web 文件服务之间可移植，请将声明输出写为普通文件（`cp --reflink=auto` 或复制），而不是符号链接。树内相对符号链接会被归档传输原样接受，但 Web 文件服务和 zip 下载仍绝不跟随它，因此当产物必须通过 Web API 提供或下载时，请复制真实文件。

在个人模式之外，集群连接管理仅限管理员。详情见 REST API 参考中的[集群连接与远程
执行](../reference/web-api.md#cluster-connections-remote-execution)，以及 HPC 服务模式见[部署模式](deploy-modes.md#mode-3-hpc)。

---

## 监控任务 {#monitoring-jobs}

提交后，使用集群原生工具：

```bash
# SLURM
squeue -u $USER

# PBS
qstat -u $USER

# SGE
qstat

# LSF
bjobs
```

或配合检查点文件使用 oxo-flow 状态命令：

```bash
oxo-flow status .oxo-flow/checkpoint.json
```

`oxo-flow cluster status` 回答两个问题。对于通过 `run --profile <cluster>` 运行的部署，它读取最新运行目录（`.oxo-flow/runs/latest`，或 `--run-dir <DIR>`），每个规则实例打印一行——通过 `jobs/<instance>/job.id` 将调度器 ID 映射回来——并给出各状态计数：

```bash
$ oxo-flow cluster status
Cluster: run .oxo-flow/runs/latest
  completed 12   running 3    pending 47      failed 1
  instance            job      state    elapsed    exit
  align_all_9c4e12  1400_1   running  2:24:11    -
```

`--json` 为仪表板发出相同文档。日志方面，`oxo-flow cluster logs <id-or-instance>` 先读取引擎捕获的 `logs/<instance>.out/.err`，再读取计费存储，因此适用于没有 `slurmdbd` 的站点；`--tail N` 修剪输出。

**带 `--all` 或没有运行目录时**，它回退到原始调度器视图。没有 ID 时，列出调度器当前为你的用户报告的所有任务——这是直接 `cluster submit` 后的自然检查：

```bash
$ oxo-flow cluster status --all
Cluster: Executing 'squeue -u alice --noheader -o %i|%T'...
Cluster: 2 queued jobs
  12345: running
  12346: pending
```

**带 ID 时**（提交/运行输出的那些），它只回答这些任务，并从调度器计费存储结算已完成任务：

```bash
oxo-flow cluster status 12345 12346
oxo-flow cluster cancel 12345
```

每个集群操作都以相同方式解析后端：优先 `--backend` / `-b` 参数，其次 `$OXO_FLOW_CLUSTER_BACKEND`，最后 `slurm`。在 SLURM 站点无需输入 `-b`；在 PBS 站点只需设置一次环境变量（`export OXO_FLOW_CLUSTER_BACKEND=pbs`）。显式但拼错的值仍会被直接拒绝（`unknown cluster backend '…' — expected slurm,
pbs, sge, lsf, kubernetes (k8s), aws-batch, gcp-batch, or tencent-batch
(Tencent Cloud BatchCompute)`）——默认值绝不会吞掉错误名称。

### 资源账本与调度器限制 {#resource-ledger-and-scheduler-limits}

`oxo-flow report --run <DIR> --resource-ledger` 将存储的计费记录转换为归一化的 `oxo-flow.resource-ledger/v1` 文档（JSON 或 CSV——见[`report`](../commands/report.md#resource-ledger-resource-ledger)）。集群路径将调度器测量值与提供数据的程序一起持久化到检查点的 `resource_usage` 映射，因此账本中每个数字都可追溯到原始字段。

各调度器可提供的数据：

| 调度器 | 计费来源 | 报告内容 |
|---|---|---|
| SLURM | `sacct` | 退出码、`ElapsedRaw`/`Elapsed`、`MaxRSS`、`TotalCPU`、`Submit`→`Start` 等待、`AllocCPUS`、`NNodes`、`AveDiskRead`/`AveDiskWrite` |
| PBS | `qstat -x` | 退出码、`resources_used.walltime` / `.mem` / `.cput` |
| SGE | `qacct` | 退出码、`ru_wallclock`、`ru_maxrss`、`cpu` |
| LSF | `bacct` | 仅终止状态 |
| 无 `slurmdbd` 的 SLURM | `scontrol` | `JobState` + `ExitCode`（仅控制器缓存） |
| Kubernetes / AWS Batch / GCP Batch / Tencent Batch | — | 无；账本携带来源说明，而不是编造零值 |

比较数字前值得了解的限制：

- **尊重 `sacct` 缺项。** 计费存储留空的列（或早于扩展 `--format` 请求的存储）对应指标为 `null`/空 CSV 单元格，绝不是 `0`。所有云后端也一样：不调用计费 API，因此每个测量值都是未知，而非假定值。
- **内存是峰值。** `MaxRSS` 是任务各步骤行的最大值（分配行和 `.batch` 行描述相同工作，相加会重复计算）。账本的运行级内存取各规则最大值。
- **PBS/LSF/SGE 数组元素是聚合判定。** 此适配器按数组基础 ID 轮询这些后端；记录在 `skip_reason` 中注明来源，并撤回聚合的退出码、内存和 CPU。账本将这些元素的测量值报告为未知，而不是把聚合值归因于单个元素。
- **调用边界。** 每次集群运行在提交任何任务前将先前记录的规则标记为未执行；结算规则会清除标记，而无操作重跑（无提交）、子集提交或被失败阻塞的规则保持标记。因此账本将集群无操作报告为 `rules_executed: 0`，而不是复用上次运行的基准。
- **CPU 计费以整秒为单位，因此这里的 `cpu_second_rate` 预算较粗糙。** 调度器计费记录（`TotalCPU`、`Elapsed`、`resources_used.walltime`/`.cput`、`ru_wallclock`、`cpu`）通过与 `--acct` 导入器相同的共享解析器（`oxo_flow_core::backend::cluster::parse_accounting_duration_secs_f64`，语法见 [`report` → 资源核算](../commands/report.md#resource-accounting-acct)）读取时长，但检查点字段是整 `u64` 秒：亚秒精度被截断（`00:00:04.500` → `4`），因此 CPU 时间少于一秒的规则报告 `0`，即使上限极小，也不对 `cpu_second_rate` 预算产生贡献。`--acct` 对账保留同一语法的小数。需要计算短规则时，请使用 `gb_second_rate`（`MaxRSS` × 实际耗时）为集群预算定价（见[成本预算](resource-tuning.md#cost-budgets-max_cost)）。
- **与独立导出对账。** `--resource-ledger --acct <sacct.csv>`（仅 JSON——CSV 没有对账列，因此 `-f csv` + `--acct` 会作为用法错误失败关闭）将 CSV 缩减为本次运行执行的规则（整个账户 `sacct -a` 导出中的无关任务会被忽略，并在来源说明中计数），聚合每条剩余规则的最新提交（其分配/`.batch`/步骤行合并，重试规则以数值最大的任务 ID 胜出），求和到 `run.scheduler_totals`，并在 `run.scheduler_source` 中指出原始侧自身来源。超过 5%（下限 1 秒 / 1 MiB）的差异列于 `run.conflicts`，同时指出两个数值和两个来源；`run.reconciliation` 记录比较了哪些指标、跳过哪些及原因。未覆盖每条已执行规则的 CSV 被视为覆盖缺口，而不是冲突。

---

## 驱动默认值与 `[cluster]` Profile 配置块 {#driver-defaults-and-the-cluster-profile-block}

`run --profile` 通过后端驱动提交和跟踪任务，其内置默认值（`max_submitted` 50、`max_array_size` 1001、`poll_interval` 5s）在 [`DriverConfig` 表](../reference/execution-backends.md#backenddriver)中统一规定；profile 的 `[cluster]` 块覆盖这三个参数。完整带注释 TOML 示例（每个键、省略时回退的驱动默认值，以及规则自身 `time_limit` 何时优先）在[集群提交](../commands/run.md#cluster-submission)中仅保留一份——该副本是权威来源。

`extra_args` 条目作为调度器指令**原样**发出——拼写错误会按原样到达调度器（`cluster submit --extra-arg` 同样如此）。但它们会先经过验证（issue #1794）：每个条目非空、不含控制字符或换行，且必须以 `-` 开头（内部空格仍合法，例如 `"-l ngpus=2:type=a100"`）。profile 的 `partition`（以及规则的 `resources.partition`）和 `account` 同样验证：单一 token，不含控制字符、空白或逗号，且不以 `-` 开头。集群 CLI 操作按 flag > `$OXO_FLOW_CLUSTER_BACKEND` > `slurm` 解析 `--backend`（见[监控任务](#monitoring-jobs)）；profile 块的 `backend` 键仍为必填，并以相同严格方式验证。

### 放置策略（`[cluster.placement]`） {#placement-policy-clusterplacement}

在多分区集群上，可以让 `run --profile` 按每次提交选择分区和节点，而不是把所有作业固定到一个静态分区。该块为 opt-in：没有它时不运行探测，渲染脚本和提交 argv 与之前版本逐字节相同。

```toml
[cluster.placement]
partitions = ["cpu", "gpu"]            # ordered pool; required
strategy   = "most-free"               # or "first-fit" (default) / "least-allocated"
match      = ["memory", "cpus", "gpu"] # default all three
probe      = "auto"                    # scontrol | pbsnodes | qhost | bhosts
probe_timeout = "5s"                   # per attempt; retried once then fallback
respect_rule_partition = true          # a rule's resources.partition narrows the pool
fallback   = "profile-partition"       # or "fail" / "scheduler"
```

每次提交前，引擎运行后端的只读节点探测（SLURM `scontrol show node -o`；PBS/TORQUE `pbsnodes -a`；SGE `qhost -q -F -st`，回退到 `-q -F`；LSF `bhosts`/`lshosts`/`lsload`/`bqueues`），拒绝不可用节点状态（SLURM 仅允许基本 IDLE/MIXED/ALLOCATED，可选安全标志 DYNAMIC/DYNAMIC_NORM/CLOUD；PBS/TORQUE 的 down/offline/stale/unknown/...；SGE 的 disabled/suspended/alarm/unknown/error 队列状态；LSF 的 closed/非 `ok`），按 `match` 中的请求维度减去本次运行尚未被调度器反映的在途预留来过滤节点，并按规则选择一个 `(partition, node)`（`first-fit`：池/节点顺序；`most-free`：最大空闲内存/CPU/GPU；`least-allocated`：最低已分配比例）。较新探测仅在其观测分配高出基线并覆盖整个预留时才将该预留记为已反映；较小的增量保持完整计数（保守：在部分反映或部分外部分配时可能过度扣除）。至少与待处理预留一样大的外部分配无法与本次运行的已反映分配区分，并可能将其计入（残余少扣）。数组每个块取一个决策，逐元素检查资源，并让块预留跨正在结算的元素引用计数（仅在最后一个元素结算后释放）。提交使用调度器 CLI 覆盖（`--partition/--nodelist`、`-q`，以及 PBS/TORQUE 的完整资源列表 `-l`：PBS Pro 保留脚本资源并加 `host=<n>`，TORQUE 用 `nodes=<n>:ppn=<threads>` 替换 `nodes=`；SGE `-l h=`，LSF `-m`）；这些命令行覆盖优先于脚本指令（包括 `extra_args`，它们仍按历史位置保留在脚本中）。

探测超时（杀死进程组并准确报告小数时长）、非零退出、输出格式错误或不完整快照（已配置的池分区没有任何报告节点）会重试一次，然后采用 `fallback`：`profile-partition`（默认；既有规则/profile 优先级，无节点固定，警告事件 `PLACEMENT_FALLBACK`）、`fail`（失败关闭，不提交任何内容）或 `scheduler`（将池交给调度器作为其原生多分区/队列请求；PBS 上拒绝）。报告缺失、空或 `(null)` 的 `Partitions` 的 SLURM 节点位于每个池之外，会被跳过而不会使探测失败。终止性探测失败在每次运行内缓存 30s，使大规模就绪波次不会重复超时链。`fallback = "fail"` 同样在成功探测但没有匹配节点时适用。

每个决策都可观测：`status.json` 和 `events.jsonl` 携带 `placement: {partition, node, source, strategy?, fallback_reason?}`（无节点固定时 `node` 为 `"scheduler"`；名为 `scheduler` 的真实节点仍会被固定），`cluster status` 打印放置列并在 `--json` 中包含 `placement`，检查点记录 `rule_runs.<rule>.placement`。启用放置的 `WAITING` 事件在可用时包含调度器待处理原因（SLURM 上 `squeue %r`，PBS 上 `qstat -f` 注释）；放置关闭时不运行原因查询，文本保持 `pending for Ns`。提交错误会指明所选分区和节点。

使用 `dry-run --profile <NAME>` 预览策略和合格池（不探测）；添加 `--resolve-placement` 执行一次只读探测，打印选择的近似预览。它按数组签名（模板、指令、依赖）静态分批计划规则，上限为 `min(max_array_size, max_submitted)`，并核算静态块预留；它不模拟每轮配额、运行时 `when` 门禁、结算时机或跨规则在途竞争，因此实际运行可能以不同方式拆分块。`[cluster.placement]` 仅支持 SLURM、PBS、SGE 和 LSF——云/非 HPC 后端在计划期拒绝它（`CLUSTER_PLACEMENT`），静态 `cluster submit` 也拒绝它，因为无法为手动提交解析放置。完整参考（验证错误、各调度器状态/字段规则、决胜规则、CR_CPU 内存、TORQUE/SGE/LSF 解析、回退语义和后端限制）见[工作流格式参考](../reference/workflow-format.md)。

### 集群参数表面 {#cluster-flag-surface}

`run --profile` 不会使用每个 `run` 参数。以下参数会被解析，但对集群路径无效——标记行打印警告并继续运行（`-j` 被静默丢弃）：

| `run` 参数 | 集群路径行为 |
|---|---|
| `--retry` | 警告并丢弃——集群路径没有引擎侧重试。失败规则记录在检查点中，由 `resume`（检查点路径参数）或 `run --resume-failed` 重新排队。 |
| `--timeout` | 警告并丢弃——每任务实际耗时来自 profile 的 `[cluster]` `walltime` 键或规则自身 `time_limit`；`--walltime` 参数仅存在于 `cluster submit`。 |
| `--max-threads` / `--max-memory` | 警告并丢弃——单规则 `[resources]` 和 `[cluster]` profile 驱动调度器限制；`[resource_budget]` 执行提交前检查。 |
| `--max-gpus` / `OXO_FLOW_MAX_GPUS` | 警告并丢弃——GPU 分配由集群调度器负责；渲染 GPU 指令不变（此路径绝不使用本地容量池）。 |
| `-j` / `--jobs` | 静默不适用——集群并发由 `max_submitted`（profile 键或 `--max-submitted`）控制，并受 `[resource_budget] max_jobs` 截断。 |
| `--skip-env-setup`、`--ai-recover` | 警告：规则环境在每个任务脚本内的计算节点上准备；例外是 singularity pull URI，除非设置 `--skip-env-setup`，否则会在提交主机解析到环境缓存。`--skip-env-setup` 禁用这些提交主机拉取——环境缓存中缺失的 singularity pull URI 必须预暂存或通过 `[cluster.singularity_sifs]` 映射，否则会在任何任务提交前失败。AI 恢复不在集群路径运行。即使设置 `--skip-env-setup`，`[[references]]` 条目声明的环境仍会在参考构建期间于提交主机准备——与本地执行器一致，本地执行器也不将该参数转发给 `auto_build_references`。 |

声明的 `[resource_budget] max_cost` 表在集群路径上**确实**强制执行：它不消耗 `run` 参数，因此既不会警告也不会丢弃。停止本地分发的相同账本累计逻辑，会在累计成本达到上限时停止**新的**集群提交——已提交任务运行完成，有工作遗留的停止运行以结构化状态 `cost_budget_exceeded` 结束（停止由驱动自身的成本停止错误识别，因此后续 deadline/stall 失败绝不会被重新标记为预算停止），打印终止失败/阻塞摘要和计数行，其中包含停止前已结算记录，并在 `--json` 中发出这些计数。如果最后提交的任务在无剩余可提交工作时突破上限，运行保留自身 `completed`/`failed` 判定，并在 `--json` 摘要中携带 `cost_budget` 详情；在 `on_unknown = "report"` 下完成且累计值未知的运行携带同一 `cost_budget` 详情（`accrued: null`、`pending_ready: []`），并打印列出问题规则的 `Cost budget:` 控制台行（见[资源预算](../how-to/resource-tuning.md#cost-budgets-max_cost)和[`report` → 成本累计](../commands/report.md#cost-accrual)）。`max_threads`/`max_memory`/`max_jobs` 上限保留各自的提交前检查。

`run --profile` **确实构建 `[[references]]`**（issue #1580）：任何输出缺失或定义/来源/配置指纹变化的参考，都会在推导提交计划前于提交主机（登录节点）物化，通过与本地执行器相同的 `auto_build_references` 辅助函数完成。参考构建是登录节点工作，而非调度任务——随后使用方规则在构建产物就位后提交（重建使受影响使用方失效，并纳入提交计划）。`--skip-ref-build` 在集群路径上受支持，会跳过此步（假设参考已预构建），与本地路径一致。参考构建失败会在任何任务提交前以构建错误中止运行。`dry-run --profile <name> --json` 报告集群运行将执行的相同 `reference_builds` 列表。独立的 `oxo-flow cluster submit` 只渲染任务脚本，绝不构建参考；请先运行 `oxo-flow run --profile <name>`（或本地 `run`）以物化它们。

**集群路径上的生命周期钩子（issue #1599）。** 规则级 `pre_exec` 渲染到任务脚本：它在计算节点上于 `envvars`/tmpdir 导出和 `shell_prelude` 之后、规则主体之前运行，位于子 shell 中；守卫在钩子运行前于 `.oxo-flow/pre_exec/<token>/<hash>` 写入 `.started` 标记，仅在成功后写入 `.ok` 标记（任何失败——`exec`、`trap - EXIT; false` 或信号终止——都会留下没有 `.ok` 的 `.started`，并在规则运行前中止任务；快速失败，与本地执行器一致；多行钩子内子 shell 保持 prelude 的 `set -e` 生效）。标记以每次提交的唯一 token 为键，规则在每种状态结算后都会删除，因此陈旧标记绝不会抑制后续合法的 `on_failure`。`pre_exec` 失败意味着规则从未启动，因此与本地执行器一致，规则级 `on_failure` 钩子**不会**触发。钩子能看到规则渲染后的占位符/通配符/配置值，并在规则工作目录运行。规则级 `on_success` / `on_failure` 在 `run --profile` 任务结算时于**提交主机**运行：`Success` 触发 `on_success`，`Failed` 和 `TimedOut` 触发 `on_failure`，`Cancelled` / `Skipped` 都不触发。中断（Ctrl-C / SIGTERM / SIGHUP）将其取消的每个在途规则记录为 `Failed`（`interrupted by <signal>`），并触发一次 `on_failure`；轮询超时同样将被取消在途规则记录为 `Failed`（`poll timeout exceeded`），并触发一次 `on_failure`。工作流级 `on_complete` / `on_error` 在 `run --profile` 每条路径的终止结果时触发一次——干净成功（包括不提交任何任务的全部最新重跑）、成本预算停止、驱动错误、轮询超时和中断（中断运行触发 `on_error`）。结算时钩子（`on_success` / `on_failure` / `on_complete` / `on_error`）为尽力而为（失败只警告），并使用规则/工作流占位符和配置值渲染。独立的 `oxo-flow cluster submit` 只渲染脚本：它应用 `shell_prelude`、相同的未绑定占位符门禁和每次提交标记 token；它接受 `pre_exec`（嵌入生成脚本），但仍在计划时**拒绝** `on_success` / `on_failure` 和 `on_complete` / `on_error`，错误消息会指出违规钩子，而不是在调度器上静默丢弃它们。`run --profile` 则会在提交主机执行这些结算时钩子。

集群路径**确实**支持 `--provenance`：任务结算时，每条规则的展开输出都会像本地运行一样进行哈希，并记录到检查点的 `checksums` 映射——`provenance verify` 和新鲜度门禁从两条执行路径读取相同条目。每规则 `checksum = "sha256" | "md5"` 声明在那里也有效。没有记录任何内容的运行仍会警告，措辞与本地完成路径相同。

集群路径**确实**支持运行时 `output_pattern` 发现（issue #1581）：生产者实例完成时，驱动扫描其模式，一旦每个生产者实例都完成，就将发现的使用方实例合并进实时计划，并在同一集群运行中提交。发现的使用方实例在提交前通过与声明规则相同的计划时集群门禁（预算、检查点重入、`localrule`、`scratch`、未绑定占位符包括 `pre_exec` token、Kubernetes 镜像来源证明），并像声明规则一样注册结算时 `on_success` / `on_failure` 钩子。零匹配警告、必需失败取消/`--keep-going` 行为和失败归因与本地路径一致：因生产者失败而未实例化的使用方在 "Failed rules:" 块中显示为结构化条目（`not instantiated — output_pattern producer '<template>' failed`），发现扫描错误会以合成失败记录使生产者实例失败。（`checkpoint =
true` 重入仍仅限本地，并在计划时被拒绝。）

集群路径**确实**支持 `--keep-going` / `-k`。它只控制一个决策——`required = true` 规则失败对在途工作的影响：

| 模式 | 必需规则失败 | `required = false` 规则失败 |
|---|---|---|
| 默认 | 取消每个在途任务，不分发后续波次（排队的独立规则保持未提交），然后非零退出 | 绝不取消；记录失败、依赖者阻塞、运行以 0 退出 |
| `-k` / `--keep-going` | 在途任务完成，就绪独立实例继续分发直到队列耗尽，失败规则依赖者保持阻塞——然后非零退出（必需规则失败） | 与默认相同 |

中断（Ctrl-C / SIGTERM / SIGHUP）和驱动内部错误无论 `-k` 如何都会取消每个在途任务；该参数绝不会软化判定——有必需失败的运行在两种模式下都非零退出。

---

## 调度公平性 {#scheduling-fairness}

集群提交遵循与本地执行相同的公平性契约：

- **遵守优先级**：每轮按有效优先级顺序提交就绪规则——声明 `priority` 加优先级老化（就绪规则在 `max_submitted` 上限外等待的每轮获得 +1）。因此，停在上限的生产者会在 `priority gap` 轮后超过新到的高优先级规则——优先级反转饥饿无法持续。
- **默认在必需失败时取消在途任务**：必需规则失败时，驱动取消每个已提交任务（`scancel`/`qdel`/`bkill`），且不分发后续波次——仍等待于 `max_submitted` 之后的就绪独立规则绝不会提交——然后运行退出，因此不存在孤立集群任务。使用 `-k` / `--keep-going` 时，这些任务改为完成，就绪独立实例继续分发直到队列耗尽，失败规则依赖者保持阻塞，运行仍非零退出（见[集群参数表面](#cluster-flag-surface)）。
- **调度器队列内等待**遵循调度器自身排序，可通过 `squeue`/`qstat`/`bjobs` 查看（任务 ID 按规则记录在运行目录下）。本地 60 秒 "waiting for resources:" 诊断按设计没有集群对应项——资源池位于调度器，而非引擎。

### 每样本分发顺序 {#per-sample-dispatch-order}

默认情况下，同优先级按实例名称决胜。展开实例名称为 `<rule>_<group>_<sample>`，因此该决胜规则将同一规则的所有实例归组：每样本流水线先提交所有 `align` 实例，再提交所有 `qc` 实例，最后提交所有 `merge` 实例。第一个 `merge` 必须等到最慢样本的生产者完成，且在运行结束前没有任何单样本结果。

设置 `[engine] dispatch_order = "sample"`，优先按样本绑定排序同优先级项，再按规则声明顺序：

```toml
[engine]
dispatch_order = "sample"

[[sample_groups]]
name = "cohort"
samples = ["S1", "S2"]

[[rules]]
name = "align"
output = ["out/{sample}/align.bam"]
shell = "align {sample} > out/{sample}/align.bam"

[[rules]]
name = "qc"
output = ["out/{sample}/qc.txt"]
shell = "qc {sample} > out/{sample}/qc.txt"

[[rules]]
name = "merge"
input = ["out/{sample}/align.bam", "out/{sample}/qc.txt"]
output = ["out/{sample}/merge.txt"]
shell = "merge out/{sample}/align.bam out/{sample}/qc.txt > out/{sample}/merge.txt"
```

两个生产者独立读取相同样本，`merge` 将它们连接。默认 `"rule"` 模式下就绪列表为 `align_S1, align_S2, qc_S1, qc_S2, …`；`"sample"` 模式下为 `align_S1, qc_S1, align_S2, qc_S2, …`。优先级老化仍是主键：等待一轮的样本 2 生产者获得 +1，可能先于样本 1 新就绪的 `merge_S1` 运行。因此样本模式在同优先级决胜中保持每样本阶段相邻，并减少按阶段批处理，但每样本排空是尽力而为，并非保证。总工作量和 `max_submitted` 上限不变。

该设置只是对*当前就绪*规则的决胜规则：绝不会重排依赖，也不会把样本 2 的独立生产者延迟到样本 1 的未完成阶段之后。`priority` 仍是主键——声明（`+ aging`）优先级更高的规则仍可插队，这对真正紧急的一次性规则有用。每规则紧急程度使用 `priority`，每样本流水线流动使用 `dispatch_order = "sample"`。

本地执行和集群驱动遵循相同顺序。默认 `"rule"` 模式与之前版本逐字节一致。

---

## 另请参阅 {#see-also}

- [架构：集群后端](../reference/architecture.md)——集群模块内部设计
- [环境系统](../reference/environment-system.md)——HPC 上的 Singularity 和 Docker
- [`run` 命令](../commands/run.md)——`--max-threads`、`--max-memory`、`--skip-env-setup`、`--cache-dir`
- [`cluster` 命令](../commands/cluster.md)——集群提交参考
