# oxo-flow provenance {#oxo-flow-provenance}

使用存储的校验和验证输出文件完整性，比较两个检查点记录的输出校验和，生成可移植的运行证明，并将一次运行导出为 Workflow Run RO-Crate。

## 用法 {#usage}

```
oxo-flow provenance verify [OPTIONS] <CHECKPOINT_PATH>
oxo-flow provenance diff [OPTIONS] <LEFT_CHECKPOINT> <RIGHT_CHECKPOINT>
oxo-flow provenance export-crate [OPTIONS] <CHECKPOINT>
```

## 说明 {#description}

重新计算输出文件的 SHA-256 校验和，并与检查点中先前记录的值比较（检查点由 `oxo-flow run --provenance` 生成）。报告任何不匹配、缺失文件或未验证输出。

头部还会显示运行开始时记录的工作流来源信息——工作流所在仓库的 git HEAD SHA、内容摘要（`sha256:<hex>`，取自运行启动时读取的顶层工作流文件），以及工作流文件是否有未提交变更的标记——因此每次验证都能指明产出结果的精确工作流版本（见 [工作流版本控制](../reference/versioning.md)）。内容哈希仅覆盖顶层工作流文件；对于 `[[include]]` 工作流，身份由该文件加上单独记录的 include 解析（`include_resolutions`、每个 include 的 checkout SHA——见 [工作流版本控制](../reference/versioning.md)）构成。如果文件在运行启动时处于脏状态，内容哈希就是实际执行了哪些字节的权威记录；单靠 HEAD SHA 无法区分同一未提交文件的两次运行。

内容摘要不仅被记录，还会被**验证**：verify 会对检查点指定的工作流文件重新哈希，并与记录摘要比较。运行后编辑工作流属于验证发现——`✗ workflow content check: workflow changed since the run …`，退出码为 1，与输出校验和漂移完全相同。如果记录路径上的工作流缺失或不可读（例如检查点被迁移），会报告为无法验证但不失败，以保持输出校验和审计可用。使用不同 `--arg` 覆盖调用同一文件的两个运行共享原始摘要，但绝不会共享同样存储在检查点中的、考虑覆盖的 `workflow_resolved_hash` 指纹——它是运行间身份标签（见 [工作流版本控制](../reference/versioning.md)）。相同字段也出现在 `--json` 的 `verify` 文档中（`workflow_git_sha`、`workflow_content_hash`、`workflow_resolved_hash`、`workflow_content_check` 的 `status` 为 `matched`/`changed`/`unverifiable`，以及 `workflow_git_dirty`）。

内容检查仅覆盖**工作流文件的字节**。规则声明的 `script =` 文件会进行内容指纹识别——检查点的 `rule_fingerprints` 现在携带对脚本敏感的身份——并由工作流锁固定（`LOCK-008`），但 `provenance verify` 不会重新推导规则指纹，因此单靠它无法发现脚本正文在运行后被修改。验证时检查本可根据工作流文件、解析后的配置和被引用脚本文件重新推导记录的指纹——这比新增检查点字段更轻量——但将脚本摘要绑定到可移植证明属于带版本号的产物变更，此处不实施。请使用 `oxo-flow lock --check`（CI）或 `run --locked`（强制执行）审计脚本身份，它们会在原地编辑时失败关闭。

带有元数据表或 `[workflow.metadata_schema]` 契约的工作流还会记录**规范元数据摘要**：对解析后的带类型模式及有效元数据行计算 `sha256:<hex>`。哈希前按声明列类型规范化值（整数/浮点数重新格式化、布尔值小写、字符串去除首尾空白但保留大小写），省略空值，行按 `(id, canonical values)` 排序，列按名称排序。因此，在相同类型下携带相同逻辑行的 TSV/CSV/JSON 来源以及不同输入行顺序（包括重复 ID 表）之间，该摘要字节稳定；它指明运行消费的是**哪一张**带类型表（并被纳入 `workflow_resolved_hash`）。Verify 将其报告为 `metadata_digest`（人类格式：`• metadata digest: …`；旧检查点和无契约工作流没有此字段），但**不会**重新哈希元数据文件：重新推导需要检查点未存储的、精确的已加载表字节——该摘要是记录的身份，如同 `workflow_resolved_hash`，不是重新验证过的声明。

在强制工作流锁下执行的运行还会在检查点中记录已验证锁的 `lock_digest`，并将其纳入 `workflow_resolved_hash`；verify 报告为 `• workflow lock digest: …`，并在 `--json` 文档中报告 `lock_digest` 键。无锁运行时该键**不存在**（绝非 `null`），因此加锁前的验证文档保持完全相同的字节形态。该摘要证明锁文档的字段就是被一起哈希的字段，并不证明这些字段由可信方编写；见 [`lock`](lock.md)。

这对于可复现、可审计的分析至关重要。

## 选项 {#options}

| 选项 | 说明 |
|---|---|
| `-v, --verbose` | 启用详细（调试级）日志 |
| `--quiet` | 抑制信息性输出——省略版本横幅；验证报告、错误和警告不受影响（已验证：输出与 `--quiet` 字节一致） |
| `--no-color` | 禁用彩色输出 |
| `--json` | 向 stdout 输出机器可读 JSON |
| `--ignore <GLOB>` | 可重复。从判定中排除检查点相对路径匹配此 shell 风格 glob 的输出。`*` 不跨越 `/`；`**` 递归匹配。匹配文件报告为 ignored，绝不计入 matched/mismatched/missing——记录的校验和本身不变 |

## 示例 {#examples}

```bash
# Generate a provenance-tracked run
oxo-flow run workflow.oxoflow --provenance

# Verify output integrity
oxo-flow provenance verify .oxo-flow/checkpoint.json

# Exclude non-deterministic reports (e.g. fastp HTML carrying timestamps)
oxo-flow provenance verify .oxo-flow/checkpoint.json --ignore 'qc/*.fastp.html'
```

## 输出 {#output}

```
Provenance Verify .oxo-flow/checkpoint.json

  • workflow git HEAD: 3f2a1c9d8b7e6f5a4c3d2e1f0a9b8c7d6e5f4a3b
  • workflow path: /home/user/proj/pipeline.oxoflow
  • cluster images: 2 rule(s)
    • align: image biocontainers/bwa:0.7.17 (biocontainers/bwa:0.7.17) — biocontainers/bwa@sha256:abc123...
    • report: system environment (no wrapper), pod base image ubuntu:latest
  • workflow content hash: sha256:e3b0c442...
  • workflow git tree: clean
  • workflow content check: verified (sha256:e3b0c442...)

  ✓ output/sample1.vcf sha256:abc123...
  ✓ output/sample2.vcf sha256:def456...
  ✗ output/report.html (expected: sha256:xxx, actual: sha256:yyy)
  ✓ .oxo-flow/chunks/chr/chr1.g.vcf.gz sha256:ccc... (cleaned by design)

Summary: 2 matched, 1 mismatched, 0 missing, 1 cleaned (by design)
```

`cluster images` 块仅出现在 Kubernetes 集群运行写入的检查点中（见 [集群镜像身份](#cluster-image-identity)）。

### 排除非确定性输出 {#excluding-non-deterministic-outputs}

某些工具会将运行时间写入报告（`fastp` 在 HTML JSON 中嵌入时间戳和耗时），因此相同输入和参数每次运行都会产生不同的 `sha256`。`--ignore <GLOB>`（可重复）在**验证时**排除匹配输出：

```
  - qc/CTR1-1.fastp.html (ignored by --ignore)
  ✓ P1/matrix.tsv sha256:…

Summary: 23 matched, 0 mismatched, 0 missing, 6 ignored by --ignore
```

排除仅在验证时生效——检查点保留记录的摘要，`provenance attest`/`diff` 仍能看到每个条目。glob 格式错误属于用法错误（非零退出），发生在读取任何文件之前，绝不会静默无效。使用 `--json` 时，**仅在提供 `--ignore` 时** `verify` 文档才增加 `"ignored"`（数量）和 `"ignored_files"`（已排序），因此不带该标志的验证保持原有字节。无校验和的回退路径同样包含这两个字段（数量 `0`、空列表）。Glob 语义为 shell 风格：`*` 不跨越 `/`；递归匹配使用 `**`。

### 集群镜像身份 {#cluster-image-identity}

Kubernetes 后端上的集群运行会为每个计划内规则记录其作业应运行的容器镜像。记录在提交前写入（因此驱动器崩溃后仍会留下）；如果运行在作业离开前中止，它会指明该作业本应运行的镜像。检查点字段为 `cluster_images`；verify 打印它，`--json` 原样携带。每条记录包含：

- `render`——`image`（规则的容器环境就是 Pod 镜像）、`wrapper-fallback`（本地环境包装器仍折叠在命令中；不为该环境声明镜像身份）或 `system`（规则完全未声明环境，因此没有可回退的包装器）。
- `kind`——提供环境的后端（`docker`、`singularity`、`conda` 等）。
- `spec`——工作流声明的容器引用。与镜像源无关：即使 `OXO_REGISTRY_MIRRORS` 改写了传输地址，也保留原始 spec。
- `image`——作业 `image:` 字段携带的引用（已应用镜像源；回退时为 Pod 基础镜像）。
- `resolved_digest`——**仅当**提交主机的本地 docker 守护进程能离线报告镜像摘要时出现。缺失表示“未在提交主机解析”，verify 会明确说明。绝不会编造摘要，而且它不证明计算节点实际拉取了什么——那需要节点侧检查，本记录有意不作此声明。

该记录是增量字段：本地/HPC 运行或旧版本写入的检查点会省略它，加载行为不变。它属于检查点级证据；可移植证明（`provenance attest`）通过未改动的 `environment.env_lock_identity` 绑定环境（容器规则在其中记录 `docker|<digest-or-unresolved>`）——`cluster_images` 不会复制到证明文档。

## 注意事项 {#notes}

- 在 git 仓库内运行时，检查点记录工作流的 HEAD 提交 SHA；verify 将其打印在工作流路径旁，使每组结果都可追溯到工作流版本。在 git 仓库外运行则省略该行——字段直接不存在。
- 只有向 `oxo-flow run` 传入 `--provenance` 时才存储校验和。
- 文件校验和采用流式 I/O（64KB 缓冲区），可处理大文件（BAM、FASTQ >100GB）而不过度占用内存。
- 不匹配和缺失文件以退出码 1 结束（适用于 CI/CD 流水线）。
- 工作流文件的字节不再匹配记录的 `workflow_content_hash` 时也以退出码 1 结束：无论是否覆盖校验和，每条验证路径都会重新检查摘要。无法验证的文件（记录路径缺失/不可读）会报告但不失败——迁移后的检查点仍可进行输出校验和审计。
- 输出路径相对于检查点记录的 `workdir`（运行执行的目录）解析，而不是检查点自身目录——因此检查点可放在任何位置（例如运行主机上的 `.oxo-flow/`，而输出从记录的运行目录读取）。旧检查点没有 `workdir` 字段时使用检查点父目录。
- 成功运行结束时由 `transform.cleanup = true` 删除的 transform 分块中间文件记录在 `cleaned_checksums` 中，报告为 `cleaned (by design)`——不计入缺失/不匹配数量，也绝不会导致验证失败。仅当检查点存在此类条目时，汇总中才显示清理数量。≤ 0.17.1 版本写入的检查点将分块记录在 `checksums` 中，清理后仍报告缺失——此区分仅存在于较新二进制写入的检查点。

### 没有存储校验和时验证 {#verify-without-stored-checksums}

如果检查点不含校验和（运行时未传 `--provenance`），verify **降级为状态汇总**：打印说明，解释未启用校验和跟踪，并列出检查点中已完成的规则，然后以退出码 0 结束。这使 `provenance verify` 可安全用于任何检查点，同时明确表明未验证完整性。工作流内容检查是唯一例外：此路径也会执行，工作流字节不再匹配记录摘要时仍以退出码 1 结束。

```
Provenance Verify .oxo-flow/checkpoint.json

  Note: No stored checksums found. Run workflow with --provenance to enable tracking.
  Found completed rules: 3
  ✓ align
  ✓ sort_bam
  ✓ trim_reads

  Hint: To verify integrity, provide a checksums file.
```

要获得真正的完整性验证，请使用 `--provenance` 重新运行。

## JSON 输出 {#json-output}

使用 `--json` 时，验证文档写入 stdout（stdout 不包含其他内容）：

```
{
  "command": "provenance",
  "verify": {
    "checkpoint": "/path/to/.oxo-flow/checkpoint.json",
    "matched": 2,
    "mismatched": 1,
    "missing": 0,
    "cleaned": 1,
    "entries": [
      {"file": "output/sample1.vcf", "status": "matched", "expected": "sha256:abc123...", "actual": "sha256:abc123..."},
      {"file": "output/report.html", "status": "mismatched", "expected": "sha256:xxx", "actual": "sha256:yyy"},
      {"file": ".oxo-flow/chunks/chr/chr1.g.vcf.gz", "status": "cleaned", "expected": "sha256:ccc..."}
    ],
    "cluster_images": {
      "align": {
        "render": "image",
        "kind": "docker",
        "spec": "busybox:1.36",
        "image": "busybox:1.36",
        "resolved_digest": "busybox@sha256:abc123..."
      },
      "qc": {
        "render": "wrapper-fallback",
        "kind": "conda",
        "spec": "",
        "image": "ubuntu:latest"
      }
    },
    "workflow_content_hash": "sha256:e3b0c442...",
    "workflow_resolved_hash": "sha256:9f86d081...",
    "metadata_digest": "sha256:6b1d3c7f...",
    "lock_digest": "sha256:0d5a7e21...",
    "workflow_content_check": {"status": "matched", "recorded": "sha256:e3b0c442...", "actual": "sha256:e3b0c442..."}
  }
}
```

`entries` 字节稳定：先按路径排序列出已存储文件，再按路径排序列出已清理文件。检查点未记录内容摘要时（旧检查点），`workflow_content_check` 为 `null`；`status` 为 `matched`（文件重新哈希与记录摘要一致）、`changed`（运行后字节已变——退出码 1）或 `unverifiable`（记录路径缺失或不可读——省略 `actual`，退出码 0）。`workflow_resolved_hash` 是 [工作流版本控制](../reference/versioning.md) 描述的考虑覆盖的运行身份指纹。检查点没有存储校验和时，仍输出文档，并用 `note` 字段描述降级。

## 比较两个检查点（`provenance diff`） {#comparing-two-checkpoints-provenance-diff}

`provenance verify` 根据磁盘文件检查**一个**检查点。`provenance diff` 比较**两个**检查点**记录的**输出校验和——例如同一工作流的两次运行，或两个主机上的同一工作流。它提供机器可读的基础能力，用于判断两次运行是否在每个已记录产物哈希上达成一致，无需手工比较 JSON。

### 用法 {#usage_1}

```
oxo-flow provenance diff [OPTIONS] <LEFT_CHECKPOINT> <RIGHT_CHECKPOINT>
```

`diff` 接受与 verify 相同的全局选项（`-v/--verbose`、`--quiet`、`--no-color`、`--json`）。

### 输出 {#output_1}

```
Provenance Diff left/checkpoint.json right/checkpoint.json

  ✓ output/sample1.vcf sha256:abc123...
  ✗ output/report.html (left: sha256:xxx, right: sha256:yyy)
  - output/only_here.txt (only in left)
  + output/new_in_b.txt (only in right)

Summary: 1 matched, 1 differing, 1 only left, 1 only right
```

比较前，会通过 `report --diff` 使用的**同一共享合并**（`merge_recorded_checksums`）合并每个检查点的 `checksums` 和 `cleaned_checksums` 映射，因此两个界面绝不会对同一输入对作出不同分类——分块移入已清理桶是记账变化，不是文件变化，其合并值带有 `(cleaned by design)` 注释，因此混合配对（一侧记录在 `checksums`，另一侧记录在 `cleaned_checksums`）显示为 `differing`，而不是误报 `matched`。检查点没有内嵌 `checksums` 对象时，`diff` 回退到 `provenance verify` 读取的同一旧版伴随文件 `checkpoint.checksums.json`。产物分为四类：

- `matched`——两侧都有，校验和相同。
- `differing`——两侧都有，校验和不同。
- `only_left` / `only_right`——仅一侧有记录。

### 退出码 {#exit-code}

所有记录产物一致时 `diff` 退出 **0**；任何产物不同或仅一侧记录时退出**非零**——因此 CI 可直接以产物一致性为门禁。

### JSON 输出 {#json-output_1}

使用 `--json` 时，文档写入 stdout（stdout 不包含其他内容；供人阅读的表格保留在 stderr）：

```
{
  "command": "provenance",
  "diff": {
    "left": "/path/to/left/checkpoint.json",
    "right": "/path/to/right/checkpoint.json",
    "matched": 1,
    "differing": 1,
    "only_left": 1,
    "only_right": 1,
    "entries": [
      {"artifact": "output/sample1.vcf", "status": "matched", "left": "sha256:abc...", "right": "sha256:abc..."},
      {"artifact": "output/report.html", "status": "differing", "left": "sha256:xxx", "right": "sha256:yyy"},
      {"artifact": "output/only_here.txt", "status": "only_left", "left": "sha256:zzz"},
      {"artifact": "output/new_in_b.txt", "status": "only_right", "right": "sha256:www"}
    ]
  }
}
```

`entries` 字节稳定（按产物路径排序）。检查点缺失或格式错误会给出清晰错误（非零退出），绝不会 panic。

## 可移植运行证明（`provenance attest`） {#portable-run-attestations-provenance-attest}

一次运行的证据位于其自身的 `checkpoint.json`。`oxo-flow provenance attest` 将记录的各部分绑定为一份规范、可移植的文档——`oxo-flow.attestation/v1`——可交给另一方，并可选择签名。

### 用法 {#usage_2}

```bash
# Unsigned document (JSON on stdout)
oxo-flow provenance attest .oxo-flow/checkpoint.json --json

# Signed, written to a file
openssl rand -hex 32 > attest.key            # or any 32-byte / 64-hex seed
oxo-flow provenance attest .oxo-flow/checkpoint.json \
    --sign --key attest.key -o run.attestation.json

# Verify (exit 0 valid, 2 invalid signature, 3 key mismatch, 4 malformed)
oxo-flow provenance attest-verify run.attestation.json --key attest.key --json
```

`CHECKPOINT` 可以是检查点文件，也可以是包含 `checkpoint.json` / `.oxo-flow/checkpoint.json` 的运行工作目录。

### 文档绑定内容 {#what-the-document-binds}

- `workflow`：路径、git HEAD SHA、脏标记、原始内容摘要、考虑覆盖的解析指纹、消费带类型队列元数据表时的规范元数据摘要，以及——增量地，仅在运行受锁强制时——已验证工作流的 `lock_digest`
- `includes`：记录的 include checkout SHA（repo@ref → HEAD）
- `config`：解析后的配置快照；敏感值在检查点中已是 SHA-256 摘要，绝非明文
- `inputs`：记录的输入清单（`rule:path` → 哈希，大文件/旧文件回退为大小/mtime）
- `outputs` / `cleaned_outputs`：记录的逐产物 SHA-256 校验和，有意清理的临时输出单独保留
- `environment`：记录的环境身份映射
- `outcome`：已完成/失败规则及推导状态
- `checkpoint.format_version`

所有映射按键排序，因此连续输出两次得到字节相同的文档。

### 不绑定内容 {#what-it-does-not-bind}

- 任何输出的生物学正确性，或文件在另一台机器上的存在性。
- 法律或法规资质，也没有 PKI/密钥服务身份：有效签名只证明**这些字节**由通过验证的密钥签署，不证明谁持有该密钥。

### 签名 {#signing}

对移除 `signature` 字段后的文档进行 Ed25519 签名；文档携带 `{alg, public_key, signature}`（十六进制）。`--sign` 要求显式 `--key` 文件（64 个十六进制字符或 32 个原始字节）——命令绝不会静默生成密钥材料。

### 退出码（`attest-verify`） {#exit-codes-attest-verify}

| 代码 | 含义 |
|---|---|
| 0 | 签名有效，或文档未签名（`signature_status: "unsigned"`） |
| 2 | 签名无效——已签名字节发生变化 |
| 3 | 密钥不匹配——`--key` 指定的签名者与文档不同 |
| 4 | 文档格式错误/不可读，或格式标签未知 |

### JSON 输出 {#json-output_2}

`--json` 向 stdout 打印 `{command, file, signature_status, format, workflow_content_hash, outcome_status}`；供人阅读的报告保留在 stderr。

## Workflow Run RO-Crate 导出（`provenance export-crate`） {#workflow-run-ro-crate-export-provenance-export-crate}

将一次运行的记录证据导出为 **Workflow Run RO-Crate**：符合 Workflow Run Crate（`--profile workflow`，默认）或 Provenance Run Crate（`--profile provenance`）配置的 RO-Crate 1.3 元数据文档（`ro-crate-metadata.json`），规范版本 0.6（<https://w3id.org/ro/wfrun/workflow/0.6>）。这是面向归档式使用方的互操作界面；上述证明是可自我验证的界面。

### 用法 {#usage_3}

```bash
# Print ro-crate-metadata.json on stdout
oxo-flow provenance export-crate .oxo-flow/checkpoint.json

# Materialize a crate directory (metadata + data files)
oxo-flow provenance export-crate .oxo-flow/checkpoint.json -o my-run-crate

# Add the per-rule step executions (Provenance Run Crate profile)
oxo-flow provenance export-crate .oxo-flow/checkpoint.json -o my-run-crate \
  --profile provenance
```

### Crate 携带内容 {#what-the-crate-carries}

每个值都从现有记录复制——与 `provenance attest` 读取的规范映射相同，并来自共享资源账本（`report --resource-ledger`）和带类型检查点清单。导出不实现自己的摘要逻辑：

- 工作流文件是 `ComputationalWorkflow` mainEntity（同时为 `File` + `SoftwareSourceCode`），使用记录的 `workflow_content_hash` 计算哈希。
- 运行是顶层 `CreateAction`，工作流为其 `instrument`；`startTime`/`endTime` 来自记录的规则边界，`object`/`result` 引用记录的输入和输出。
- 记录的配置键变为 `FormalParameter` 实体，通过工作流 `input` 引用，运行值作为 `PropertyValue` 实例。仅导出记录的键——空配置快照不产生任何键。
- 工作流身份摘要（`workflow_content_hash`、`workflow_resolved_hash`、`metadata_digest`、`lock_digest`、git HEAD、include 解析）由引擎命名的 `#oxo-flow-run-identity` 上下文实体携带，并从运行操作通过 `subjectOf` 引用——这些配置没有标准字段可容纳它们。
- 数据实体携带每个文件**记录的**大小（`contentSize`）和校验和（按记录的算法前缀为 `sha256`/`md5`/`sha1`/`sha512`）。导出绝不测量：导出时不哈希、不 stat、不读取文件时间戳。
- `--profile provenance` 还按配置规定的形态将每条已执行规则渲染为步骤执行：一个 `SoftwareApplication` 工具实体（记录了解析后的容器摘要时附带 `ContainerImage`——集群镜像摘要和已解析的 `docker|repo@sha256:…` 环境身份；未解析/不可用哨兵绝不会变成镜像）、一个带记录时间和命令的 `CreateAction`、`resourceUsage` PropertyValue（每个**实测**指标一个——耗时、CPU 秒数、峰值 RSS、I/O 字节——各带 QUDT 单位，并在引擎术语命名空间下有 `propertyID`），以及 `HowToStep`/`ControlAction` 连接和引擎的 `OrganizeAction`。

**未知绝非零，原样继承：** 运行未记录的指标、时间戳、大小或哈希在 crate 中**不产生**属性——绝不写 `0`、空字符串或猜测时间。实体按排序收集，图按固定顺序组装，因此即使底层文件在两次导出之间变化，同一检查点也会得到字节相同的 `ro-crate-metadata.json`。

### `-o DIR` 物化 {#-o-dir-materialization}

没有 `-o` 时，stdout 只包含元数据文档。使用 `-o DIR` 时，创建 crate 目录（`ro-crate-metadata.json` 加上工作流文件，以及记录的工作目录相对路径上仍存在的每个输入/输出文件）。已不存在的记录文件（已清理中间文件、移动的目录树）仍作为携带记录事实的数据实体；crate 描述的是**所记录**的运行——`provenance verify` 才是将这些记录与当前目录重新核对的工具。目标目录已有 `ro-crate-metadata.json` 时拒绝导出（生成器绝不覆盖）。`--json` 将人类汇总改为 stdout 上的单个机器可读文档（不带 `-o` 时，stdout 就是元数据文档本身）。

### 如实说明的局限：`ro-crate-rs-cli` 往返 {#honest-limitation-ro-crate-rs-cli-round-trip}

`ro-crate-rs-cli` 0.6.0（`rocraters validate basic -t <metadata.json>`）实现的反序列化器**比 RO-Crate 1.3 和 Workflow Run Crate 0.6 规范更严格**。针对此导出及各配置自己发布的示例实证发现：它拒绝已发布的 workflow 配置示例（报 `missing field 'name'`，位于 ROOT DATASET `./`，而非元数据描述符）；对此导出，它先要求 `datePublished`（根 Dataset，随后所有实体），再要求 `license`，最后**彻底拒绝任何引擎专用扩展键**（`Invalid keys: workflow_content_hash, workflow_path, workflow_resolved_hash, …`）——因此携带记录的身份摘要本身就与该验证器不兼容。满足它需要编造未经验证的 `datePublished`/`license` 值**并**删除记录证据——两者都属伪造元数据。因此 crate 按**已发布配置示例**构建（其结构测试采用的权威依据），而通过符合规范的验证器进行往返被记录为后续工作。导出自身的往返探针将可接受失败精确限定为已观察到的这些要求（`datePublished`/`license`/`Invalid keys`）；`rocraters` 在该集合之外的发现仍会使探针失败。

## 另见 {#see-also}

- [oxo-flow run](run.md)——使用 `--provenance` 启用校验和跟踪；运行日志（`.oxo-flow/logs/oxo-flow.log`）和报告快照携带相同工作流版本头
- [REPRODUCIBILITY.md](https://github.com/Traitome/oxo-flow/blob/main/REPRODUCIBILITY.md)

!!! info "中文翻译说明"
    本页由 coding agent 直接依据英文原文逐页翻译；命令、代码、路径和诊断标识符保持不变。如语义存在疑问，请以英文原文为准；欢迎提交术语或译文修正。

    [阅读英文原文](https://oxo-flow-docs.invalid/latest/commands/provenance/)
