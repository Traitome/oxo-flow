# 诊断引擎 {#diagnostics-engine}






!!! info "中文翻译说明"
    本页由 coding agent 直接依据英文原文逐页翻译；命令、代码、路径和诊断标识符保持不变。如语义存在疑问，请以英文原文为准；欢迎提交术语或译文修正。

    [阅读英文原文](https://traitome.github.io/oxo-flow/latest/reference/diagnostics-engine/)

> 确定性失败分析——无 AI，纯模式匹配。
> 相同输入必然得到相同诊断。

## 概述 {#overview}

诊断引擎分析失败的流水线运行并返回：

- 识别出的**错误模式**（如 OOM、命令未找到、文件缺失）
- 带证据的**可能原因**
- **修复建议**（自动修复或手动）
- 用于上下文的**相关日志行**

它**不使用 AI**。它将错误签名（日志关键词、退出码）与包含 31 个错误模式（工具、资源、数据、系统、配置类别）的精选库匹配，完整列表由 `oxo-flow diagnostics list` 枚举（见[命令参考](../commands/diagnostics.md)）；Web 领域重新导出同一表。

## 匹配语义 {#matching-semantics}

- `stderr_patterns` 为**不区分大小写的正则**，每引擎编译一次并全进程共享。条目须保持具体（加载器行、工具错误前缀）——近似词不得触发。
- **无退出码**的模式在任意非零或未知退出码上触发——绝不在退出 0 时触发。退出 0 的规则无需诊断。
- AI 监控器的失败分类器（`monitor_agent::classify_failure`）运行同一模式表，因此 AI 监控器与诊断服务分类永不矛盾。

## 错误模式库 {#error-pattern-library}

共 31 个模式、五类——工具（5）、资源（5）、数据（7）、系统（6）、配置（8）。下表覆盖最常见模式；权威列表请用 [`oxo-flow diagnostics list`](../commands/diagnostics.md) 枚举，它读取引擎自身模式表（Web crate 经 `crates/oxo-flow-web/src/domains/execution/diagnostics.rs` 重新导出）。

### 工具错误 {#tool-errors}

| 模式 | 签名 | 自动修复 |
|---------|-----------|----------|
| 命令未找到 | 退出 127、“command not found” | ✅ 建议 `conda install` |
| 版本不兼容 | “version mismatch/conflict”、“incompatible … version”、“unsupported version” | ❌ 建议切换版本 |
| 工具崩溃（SIGSEGV） | 退出 139、“segmentation fault” | ❌ 建议更新工具 |
| 工具崩溃（SIGILL） | 退出 132、“illegal instruction” | ❌ 检查 CPU 兼容性 |
| 工具崩溃（SIGBUS） | 退出 138、“bus error” | ❌ 检查文件系统完整性 |

### 资源错误 {#resource-errors}

| 模式 | 签名 | 自动修复 |
|---------|-----------|----------|
| 内存不足 | 退出 137/9、“out of memory”、“bad_alloc”、`\boom\b` | ✅ 提高内存上限 |
| 超时 | “timed out”、退出 124 | ✅ 提高 time_limit |
| 磁盘已满 | ENOSPC、“no space left on device” | ❌ 建议清理 |
| 打开文件过多 | “too many open files”、EMFILE、“ulimit” + 失败词 | ✅ 启动前提高 `ulimit -n` |
| CPU 上限超出 | “cpu time limit”、“cpu limit”、EAGAIN | ✅ 增加线程/CPU 分配 |

### 数据错误 {#data-errors}

| 模式 | 签名 | 自动修复 |
|---------|-----------|----------|
| 输入文件缺失 | “no such file or directory”、“cannot open”、“file not found”、退出 1 | ❌ 指出缺失路径 |
| 文件截断 | “truncated”、“unexpected end”、“premature” | ❌ 建议重新下载 |
| gzip 文件损坏 | “not in gzip format”、“invalid compressed data”、退出 1 | ❌ 验证文件为有效 gzip |
| FASTQ 质量低 | “per base sequence quality … fail/warn”、“low quality”、“poor quality” | ✅ 建议加入 fastp |
| 空文件 | “empty file”、“zero length”、“is empty” | ❌ 检查上游规则 |
| BAM 截断 | “truncated file”、“EOF marker”、“bgzf”、退出 1 | ✅ 建议 `samtools index` |
| BAM 索引缺失 | “could not open/retrieve index file”、“no index available”、退出 1 | ✅ 建议 `samtools index` |

### 系统错误 {#system-errors}

| 模式 | 签名 | 自动修复 |
|---------|-----------|----------|
| 权限拒绝 | 退出 126/13、“permission denied”、EACCES | ❌ 修复文件权限 |
| 网络错误 | “connection refused”、“could not resolve host”、“network is unreachable” | ❌ 检查网络 |
| 共享库缺失 | “error while loading shared libraries”、“cannot open shared object”、“undefined symbol”（退出 127/1） | ✅ 建议 conda install |
| 管道破裂（SIGPIPE） | 退出 141/13、“broken pipe” | ❌ 检查管道命令 |
| 信号杀死（SIGTERM） | 退出 143/15、“terminated”、`\bkilled\b` | ❌ 检查系统日志 |
| 信号中断（SIGINT） | 退出 130/2、“interrupt”、“cancelled” | ❌ 就绪后重跑 |

### 配置错误 {#config-errors}

| 模式 | 签名 | 自动修复 |
|---------|-----------|----------|
| 参数无效 | “invalid option”、“unrecognized”、“unknown option”、退出 1 | ❌ 查工具文档 |
| 缺少必需参数 | “arguments are required”、“missing required <arg>”、“must specify”、退出 1 | ❌ 补上缺失参数 |
| 通配符展开为空 | “no files/matches”、“wildcard … did not match” | ❌ 检查命名 |
| 输出含未绑定通配符 | “contains unbound wildcard”（引擎在 shell 运行前使规则失败） | ❌ 声明值来源（`sample_pattern`、`[[values]]`、`[[sample_groups]]`、`input_groups`）或移除通配符 |
| Conda 环境失败 | “CondaError”、“Solving environment: failed”、“environment.yml”、退出 1 | ❌ 核实 conda 环境名 |
| Docker 失败 | 退出 125/126、“docker daemon”、“error response from daemon” | ❌ 检查 Docker 守护进程 |
| Singularity/Apptainer 失败 | 退出 255、“singularity”、“apptainer”、“image not found” | ❌ 拉取镜像 |
| Shell 语法错误 | 退出 2、“syntax error”、“unexpected token”、“parse error” | ❌ 审阅命令 |

## API {#api}

```
GET /api/runs/{run_id}/diagnostics

Response:
{
  failed_nodes: [{
    rule: "star_align",
    error_pattern: "oom_killed",
    likely_cause: "STAR alignment needs ~32GB; currently 16GB",
    suggestions: ["Increase memory to 32GB", "Use --limitBAMsortRAM"],
    relevant_log_lines: ["FATAL: out of memory", "EXITING: 137"]
  }],
  warnings: [{
    rule: "qualimap",
    pattern: "skipped",
    suggestion: "This rule was skipped due to upstream failure."
  }],
  resource_bottlenecks: []
}
```

`resource_bottlenecks` 列出实测内存使用逼近声明上限的规则：

```json
resource_bottlenecks: [{
  "rule": "markdup",
  "metric": "max_memory_mb",
  "actual": 31.0,
  "limit": 32.0
}]
```

- `actual` 为规则采样峰值 RSS，单位 MiB（本地执行器记录到检查点基准记录），`limit` 为声明内存上限（`memory` / `resources.memory`，执行时解析）。
- `actual ≥ 80% × limit` 时标记。阈值保守，因为峰值在规则进程子树上**每 200 ms 采样**，并非精确 `getrusage` 最大值；间隔内尖峰可能漏检。集群执行规则在调度器会计存储报告峰值 RSS 时携带该值（SLURM `sacct` 跨任务行的最大 `MaxRSS`）；仅无会计的调度器（如 LSF）或会计行缺失时为 `None`。旧检查点降级为空列表。

## Web 监控器中的失败面板操作 {#failure-panel-actions-in-the-web-monitor}

失败节点可带 `auto_fixable: true` 和 `fix_action`（`description`、可选 `config_change`、可选 `command`）。**`fix_action` 仅供参考**——诊断引擎从不读取实时配置，因此 `config_change.path` / `old_value` / `new_value` 用占位值描述变更*意图*（通常 `"current"` → `"increase"`），且当前无生产者设置 `command`。没有服务器端点应用它：`POST /api/runs/{id}/retry` 仅接受 `skip_succeeded` 和 `from_rule`。

因此监控器诊断页将建议渲染为**“建议修复（手动应用）”**（路径和命令可供复制），操作标记为**“原样重试”**：点击后不修改任何内容，直接重跑同一工作流，因此未修改流水线会以相同方式失败。请先自行应用变更——编辑工作流/配置并创建新运行，或使用 CLI 已验证修复循环（`oxo-flow run --ai-recover`，其 `apply_fix` 受验证门控并原子写入工作流）。监控器绝不会在未修复时声称已修复。AI 监控器告警卡片因同样原因使用相同操作标签（“原样重试”）——其 `suggestion` 同样是文本而非可应用变更——但不显示“建议修复（手动应用）”说明。

回归覆盖：`frontend/e2e/monitor-apply-retry.spec.ts`（`advisory fix is displayed and Retry unchanged sends only the retry
request`、`no repair payload: no suggestion block, Retry unchanged still
sends no repair request`、`alert card action is relabelled Retry unchanged
without the manual-fix caption`）断言展示载荷为建议性、告警卡片仅有操作重标签（无手动修复说明），重试 POST 是唯一发送的变更。

## 扩展模式库 {#extending-the-pattern-library}

在 `crates/oxo-flow-core/src/diagnostics.rs`（`DiagnosticsEngine::new()` 内）添加模式：

```rust
Pattern {
    id: "new_pattern_id",
    category: ErrorCategory::Tool,
    exit_codes: vec![134],
    // Case-insensitive regexes — keep them specific enough that benign
    // output cannot match ("tool version 1.2" must not fire).
    stderr_patterns: compile(&["specific error text"]),
    likely_cause: "Description of the likely cause",
    auto_fixable: false,
    fix_desc: Some("Suggested fix"),
    fix_config_path: None,
}
```

每个新模式须随模块测试提供两行：

- `CANONICAL_TRIGGERS` 中的规范触发行（证明模式非死代码——模式无行或行无模式均测试失败），
- 存在近似词时，在 `BENIGN_LOG_LINES` 中提供提及词汇但非真实错误的良性行。

### 实测 FP/FN 基线 {#measured-fpfn-baseline}

`crates/oxo-flow-core/tests/diagnostic_corpus.rs` 在 `crates/oxo-flow-core/tests/fixtures/diag_corpus/` 的小型多行工具 stderr/stdout 尾部语料上运行真实 `DiagnosticsEngine` 模式表，并断言文档化基线：

- **真阳性：** 每个正例块（STAR/BWA/samtools/GATK/conda/docker 等真实多行失败尾部）触发预期模式。块确为多行：每模式文本嵌于周围工具输出（前导加调度器/shell 上下文）中，绝非裸规范触发行——少数真实签名为单条内核/shell 行的信号，其决定性行仍包裹在实际输出中。语料恰好覆盖全部 31 个模式一次；漂移门禁使语料与 `diagnostics.rs` 声明的 ID 同步。
- **误报：** 良性握手/横幅块和仅提及块在现实非零退出码下不触发任何模式。两组阴性集均由测试体系解析并断言——报告 `benign_fp` / `mention_fp` 计数是测量值，而非文档声明。

此为**仅报告**：测试体系测量现有表，不改正则或引擎行为。它是基线，**不是**引擎正确性证明——现实广度（大日志、罕见工具方言、细微多模式碰撞）仍未测量。测试体系从计数中排除通用 `unknown_error` 回退；保留与内容无关的 `oom_killed` / `timeout` 注入，因为退出 137/152 按设计就是 cgroup OOM 或 CPU 时间杀死的唯一证据。

已知附带现象（实测，非失败）：同时匹配两模式的行会触发两者。当前语料中 `bam_truncated` 块也触发 `truncated_file`（均匹配 truncated），`shared_library` 块也触发 `command_not_found`（共用退出 127）。下游自愈对列出模式排序；此测量记录重叠，而非断言其不存在。

## 科学预检与生物学契约目录 {#scientific-preflight-biological-contract-catalog}

运行时诊断分析失败执行，而**科学预检引擎**（`crates/oxo-flow-core/src/scientific_preflight.rs`，数据检查建议位于 `crates/oxo-flow-core/src/scientific_data_checks.rs`）和**生物学子类型系统**（`crates/oxo-flow-core/src/types/`）在执行*前*检查工作流 DAG。它们在浪费算力前捕获科学上不合理的配置（如单样本训练 VQSR、链特异性文库做非链特异性定量、未压缩 tabix 输入）。

### 生物学子类型违规（`TYPE-*`） {#biological-subtyping-violations-type-}

生物学类型系统验证 DAG 边上的形式格式和协调契约。

| 诊断代码 | 类别 | 生物学违规 | 自动强制转换/修复 |
|---|---|---|---|
| `TYPE-001` | 格式 | 生产者与使用方通道数据格式不兼容（如 SAM 送入 BAM 使用方） | 合成转换规则（如 `samtools view -b`） |
| `TYPE-002` | 排序顺序 | 排序冲突（如 queryname 排序 BAM 管道到依赖坐标索引的使用方） | 插入排序步骤（`samtools sort`） |
| `TYPE-003` | 索引 | 缺少伴随索引产物（如 BAM 无 `.bai`、VCF 无 `.tbi`） | 生成索引规则（`samtools index`、`tabix -p vcf`） |
| `TYPE-004` | 参考组装 | 参考版本冲突（如 GRCh38 BAM 被 GRCh37 变异检测器消费） | 仅修复提示——按匹配参考重新比对或 liftover（无合成命令） |
| `TYPE-005` | 元数据 | 缺少下游工具所需读组 `@RG` 元数据字段 | 合成 `gatk AddOrReplaceReadGroups …`（也可在比对时加读组，如 `bwa mem -R`） |
| `TYPE-006` | 压缩 | 块压缩流不匹配（如需随机访问 BGZF 却传普通 gzip）。BAM 或 CRAM 按规范本身即 BGZF，因此普通 `BAM` 满足 `compression=bgzip`；仅真实不匹配（如 `BAM` 对 `compression=zstd`，或 `VCF` 对 `compression=bgzip`）拒绝 | 重新压缩流（`bgzip`） |
| `TYPE-007` | 属性 | 可扩展属性契约不匹配：使用方声明的 `[types.*]` 属性（如 `gvcf` 隐含 `variant_type=germline`）在生产者侧缺失或值不同 | 在生产者输出类型上声明缺失 `key=value` 属性 |
| `TYPE-UNKNOWN` | 解析 | 规则输入/输出的 `types.<name>` 引用无匹配 `[types.*]` 声明（或内联规格解析失败） | 修正类型名或补 `[types.*]` 声明 |
| `TYPE-INSPECT` | 内省 | 声明类型文件的头内省失败（不可读/损坏/空头），无法检查生物学契约 | 验证文件完整性和权限，或从生产者恢复 |
| `TYPE-008` | 不可验证边（建议性） | 有类型使用方从完全未声明 `[types]` 的生产者读取，边无法检查——契约未知而非违规 | 在 `[rules.types].outputs`（或 `[types.<name>]`）声明生产者输出类型，使生物学输出可验证 |
| `TYPE-009` | 不可验证构建（建议性） | 使用方声明 `reference_build` 而生产者省略，无法检查比对兼容性（仅双方均声明构建时才触发检查） | 声明生产者 `reference_build`，使针对使用方所需构建的比对可验证 |
| `TYPE-010` | 不可配对边（建议性） | 两规则均声明 `[types]`，但生产者无输出通道名匹配使用方输入通道名，因此无契约可配对，类型边本会静默通过。每边仅触发一次，且仅零通道配对时 | 用相同通道名键控生产者 `[rules.types].outputs` 和使用方 `[rules.types].inputs`（或与规则输入/输出路径对齐），使契约可配对 |

`TYPE-001` .. `TYPE-007` 为已证实违规：使 `oxo-flow validate` 失败并在预检中中止 `oxo-flow run`。`TYPE-008`、`TYPE-009`、`TYPE-010` 为**建议性**——报告*不可验证*边（契约缺失或不可配对，而非不匹配），以警告出现（如科学预检目录中），绝不使运行失败。

检查器为 `TYPE-001`–`TYPE-007` 违规合成具体转换命令时，命令原样显示在发出的诊断上——JSON 输出（`validate --json`、`lint --json`）的 `coercion_rule` 字段，以及人类可读输出的带标签 `coercion:` 行——与文字修复提示并列，使建议可直接运行。

### 精选科学预检目录（`SCI-*`） {#curated-scientific-preflight-catalog-sci-}

确定性、有证据的规则，覆盖基因组学、转录组学、表观基因组学、宏基因组学和 DAG 硬件执行。权威列表请用 [`oxo-flow diagnostics list scientific`](../commands/diagnostics.md) 枚举，它读取引擎自身规则表。

#### 1. 生殖系与体细胞变异检测 {#1-germline-somatic-variant-calling}

- `SCI-VQSR-COHORT`：VariantRecalibrator 运行样本少于 30；GATK 建议 WGS/WES 最少约 30 样本训练高斯混合模型。小队列应使用硬过滤（`VariantFiltration`）。
- `SCI-BQSR-NO-KNOWN-SITES`：BaseRecalibrator 调用未带 `--known-sites` 资源（如 dbSNP、Mills）；无基线多态位点无法为真实变异建模。
- `SCI-MUTECT2-TUMOR-ONLY`：Mutect2 无匹配正常样本执行；体细胞调用严格依赖群体等位基因频率，会漏掉私有生殖系变异和比对伪影。
- `SCI-MUTECT2-NO-PON`：仅肿瘤模式 Mutect2 缺少 Panel of Normals（`--panel-of-normals`）；重复测序伪影会被称为体细胞突变。
- `SCI-MUTECT2-NO-GERMLINE`：仅肿瘤模式 Mutect2 缺少 `--germline-resource`；无法用群体等位基因频率先验过滤常见生殖系泄漏。
- `SCI-HAPLOTYPECALLER-GVCF-ERC`：HaplotypeCaller 生成 `.g.vcf` 路径却无 `-ERC GVCF` 或 `--emit-ref-confidence GVCF`；输出无参考置信块的平铺 VCF。
- `SCI-GENOTYPEGVCFS-NO-NEW-QUAL`：GenotypeGVCFs 未带显式质量评分标志；旧 Phred 计算在大队列中抬高变异分数。
- `SCI-DEEPVARIANT-MODEL-TYPE`：DeepVariant 未指定 `--model_type`；CNN 权重须匹配测序化学类型（`WGS`、`WES`、`PACBIO`、`ONT`）。
- `SCI-MANTA-NO-CONFIG`：Manta 结构变异检测器配置未指定参考基因组 FASTA。
- `SCI-STRELKA-NO-MANTA`：体细胞 Strelka 执行遗漏上游 Manta 的 `--indelCandidates`；显著降低小体细胞 indel 灵敏度。
- `SCI-STRELKA-TARGETS-UNCOMPRESSED`：Strelka 目标区域 BED 未压缩；Strelka 要求 bgzip 压缩并 tabix 索引的目标区域（`.bed.gz`）。
- `SCI-VEP-OFFLINE-CACHE`：Ensembl VEP 无本地 `--cache` 或 `--offline` 标志；实时 REST 查询破坏离线复现并限制批处理。

#### 2. 比对与坐标排序 {#2-alignment-coordinate-sorting}

- `SCI-BWA-MEM-NO-RG`：`bwa mem` 比对缺读组说明（`-R`）；缺 `@RG` 头会阻止下游 GATK/Picard 处理。
- `SCI-BOWTIE2-NO-RG`：`bowtie2` 比对缺读组说明（`--rg-id` / `--rg`）。
- `SCI-MINIMAP2-PRESET`：`minimap2` 未用技术预设（`-x`）；默认参数降低 PacBio、ONT 或短读段比对准确性。
- `SCI-SAMTOOLS-INDEX-UNSORTED`：`samtools index` 用于 SAM 或未排序 BAM；需要坐标排序 BAM/CRAM。
- `SCI-MARKDUPLICATES-REMOVE-DUPS`：Picard/GATK `MarkDuplicates` 设置 `REMOVE_DUPLICATES=true`；永久丢弃不一致配对和分裂读段 CNV/SV 分析所需读段。
- `SCI-HISAT2-NO-SPLICE-SITES`：`hisat2` RNA-seq 比对未带 `--known-splicesite-infile`；降低跨注释外显子的剪接发现灵敏度。
- `SCI-FASTP-DEDUPLICATION`：RNA-seq 的 `fastp` PCR 去重启用但无 UMI 条形码；移除高表达转录本的真实生物学读深。

#### 3. Bulk 与单细胞 RNA-seq {#3-bulk-single-cell-rna-seq}

- `SCI-FEATURECOUNTS-STRAND`：`featureCounts` 未显式指定链特异性标志（`-s`）；默认非链特异性（`-s 0`），错计链特异性文库。
- `SCI-FEATURECOUNTS-MULTI-OVERLAP`：`featureCounts` 使用 `-O`（多重重叠）；导致相反链重叠基因重复分配。
- `SCI-STAR-SJDB-OVERHANG`：带注释的 `STAR` 索引生成遗漏 `--sjdbOverhang`；默认 100 降低 150bp 或 75bp 读段的剪接比对。
- `SCI-STAR-GENOME-LOAD`：`STAR` 在共享批处理集群使用 `--genomeLoad LoadAndKeep`；共享内存段有节点内存耗尽和驱逐风险。
- `SCI-SALMON-LIBTYPE`：`salmon quant` 使用自动文库类型检测（`-l A`）；低覆盖文库可能选择不一致的链特异性模型。
- `SCI-SALMON-NO-GC-BIAS`：Illumina 读段的 `salmon quant` 未做 `--gcBias` 校正；无法纠正序列特异性覆盖偏倚。
- `SCI-KALLISTO-SINGLE-END-FRAG`：`kallisto quant --single` 未提供平均片段长度（`-l`）或标准差（`-s`）。
- `SCI-RSEM-NO-STRAND`：`rsem-calculate-expression` 缺显式 `--strand-specific` 设置。
- `SCI-STRINGTIE-NO-GUIDE`：`stringtie` 新转录本组装无参考 guide（`-G`）；导致转录本模型碎片化。
- `SCI-DESEQ2-MIN-REPLICATES`：差异表达分析生物重复少于 3；负二项离散估计自由度不足。
- `SCI-CELLRANGER-INTRONS`：单核 RNA-seq（snRNA-seq）的 `cellranger count` 缺少 `--include-introns`；pre-mRNA 内显子读段占核信号可达 50%。
- `SCI-SEURAT-NO-NORMALIZATION`：单细胞聚类或降维在原始计数上执行，未先 `NormalizeData` 或 `SCTransform`。

#### 4. 表观基因组学、ChIP-seq 与 ATAC-seq {#4-epigenomics-chip-seq-atac-seq}

- `SCI-MACS2-GENOME-SIZE`：`macs2 callpeak` 缺显式有效基因组大小（`-g`）；默认人类（`hs`）会使其他生物峰 p 值和 FDR 失效。
- `SCI-MACS2-BROAD-PEAKS`：`macs2 callpeak` 针对宽标记（H3K27me3、H3K9me3）却无 `--broad`；弥散富集被人为窄峰化。
- `SCI-MACS2-PAIRED-END-FORMAT`：双端数据 `macs2 callpeak` 指定 `-f BAM` 而非 `-f BAMPE`；丢弃精确配对片段长度建模。
- `SCI-CHIP-NO-CONTROL`：`macs2 callpeak` 无匹配 input 对照（`-c`）；染色质可及性偏倚导致假阳性峰升高。
- `SCI-ATAC-SHIFT-COORDINATES`：ATAC-seq 峰检测使用未移位 BAM；读段须移位（正链 +4 bp、负链 -5 bp）以居中于 Tn5 切位。
- `SCI-BISMARK-NON-DIRECTIONAL`：`bismark` 比对非方向性亚硫酸氢盐文库（PBAT）却无 `--non_directional`；丢弃超过 50% 测序读段。
- `SCI-BOWTIE-BISULFITE-MISMATCH`：亚硫酸氢盐比对使用默认严格错配评分；转化伪影需要宽松错配容忍。
- `SCI-BEDTOOLS-GENOME-FILE`：`bedtools slop`/`flank` 未提供染色体长度定义（`-g`）。

#### 5. 宏基因组学与微生物组 {#5-metagenomics-microbiome}

- `SCI-KRAKEN2-CONFIDENCE`：`kraken2` 使用默认置信阈值 0.0；共享 k-mer 导致属种假阳性高。
- `SCI-BRACKEN-READ-LEN`：`bracken` 丰度重估缺少与数据库分布匹配的读长参数（`-r`）。
- `SCI-QIIME2-DENOISE-TRIM`：QIIME2 DADA2 去噪未做 3' 质量截断（`--p-trunc-len 0`）；退化读段末端抬高错误模型和伪 ASV。
- `SCI-HUMANN-NUCLEOTIDE-DB`：`humann` 代谢分析未显式指定 ChocoPhlAn 数据库路径（`--nucleotide-database`）。
- `SCI-METAPHLAN-UNKNOWN-ESTIMATION`：`metaphlan` 使用 `--unknown_estimation` 却无显式 marker 数据库索引（`--bowtie2db`）。
- `SCI-CHECKM-NO-LINEAGE`：`checkm lineage_wf` 缺少基因组 FASTA 扩展名标志（`-x`）。

#### 6. 工作流并发、硬件与数据流 {#6-workflow-concurrency-hardware-dataflow}

- `SCI-AGG-RACE`：规则跨样本、样本对或 values 维度扇出，却声明实例无关输出路径；并发实例竞争并互相覆盖。可静态检测，因此 [`validate`](../commands/validate.md#aggregation-race-sci-agg-race-surfaced-in-validate) 也报告（警告，退出 0），不止 `dry-run`。
- `SCI-SORT-THREADS-MEM-PRODUCT`：`samtools sort -m` 每线程内存乘线程数超过规则资源预算；导致内核 OOM 杀死。
- `SCI-TMPDIR-NOT-SCRATCH`：重 I/O 工具把中间文件写入系统 `/tmp` 而非引擎管理临时空间（`${TMPDIR}`）。
- `SCI-PIPE-FAIL-DISABLED`：多阶段 shell 管道（`cmd1 | cmd2 | cmd3`）缺 `set -o pipefail`；上游工具崩溃被静默掩盖。
- `SCI-ZERO-BYTE-COMPLETION`：规则创建空二进制输出（`|| touch {output}`）掩盖失败；下游工具因损坏流崩溃。
- `SCI-MULTI-TENANT-PORT-COLLISION`：交互服务器规则指定硬编码服务器端口（如 `--port 8888`）；多租户节点发生端口冲突。

#### 7. 数据检查建议（issue #1471 Wave 1–2） {#7-data-inspecting-advisories-issue-1471-waves-12}

以下四项额外读取**本地证据**——小型头或元数据读取、一次有界目录遍历和一次受限参考校验和计算——而非只推理工作流文本。它们**仅为建议**（`ADVISORY_SCI_CODES`）：绝不使 `validate`、`dry-run`、`run` 失败，也绝不进入 AI 契约反馈循环。必需证据缺失、不可读、仍含占位符或格式错误时，检查报告**未知**（无发现），而非猜测。

- `SCI-REF-NAMING`：按**规范染色体**（`chr1`/`1`、`chrM`/`MT`……）比较参考 FASTA `.fai` contig 名与同一规则使用的 BAM `@SQ` / VCF `##contig` 名。共同规范 contig 的字面拼写从不重叠即为不匹配——因此自动染色体均匹配时 `chrM` 对 `MT` 翻转，或单个重命名头 contig，会被报告。非规范 alt/decoy contig 忽略；无共同规范染色体的参考/数据对（仅转录本 FASTA、仅 alt 集、不同构建）为未知。无法离线验证组装版本。VCF 在 4 MiB 头上限内流式读取至 `#CHROM`，绝不读取任意大的 VCF 主体；头在 `#CHROM` 前结束为未知。CRAM（头解码需参考）和 BCF 不解析，因此为未知。
- `SCI-BAM-M5`：比较 BAM 头带 `M5` 校验和的 `@SQ` 行与声明参考 FASTA 同 contig 的 MD5（不区分大小写）。参考摘要在大写碱基上计算，并去除可打印 ASCII（`0x21`–`0x7E`）之外所有字节——遵循 SAM v1.6 §1.3.2 / htslib `samtools dict` 约定——因此软屏蔽（小写）碱基、FASTA 换行、制表符、其他控制字节和高字节会规范化，而替换、编辑或不同构建的参考不会。仅比较 `@SQ` 行带格式良好 32 位十六进制 `M5` 标签且参考序列可经参考 `.fa` + `.fai` 读取的 contig；缺标签、缺/不可读 FASTA 或索引、索引行格式错误、`.fai` 无该 contig、索引偏移未通过廉价归属启发式（非零且前一字节为换行——拒绝行中陈旧或手改偏移，但行对齐陈旧偏移也以序列行换行为前导，无法与记录起点区分）、行宽超过 1 MiB、contig 需超过 800 万 FASTA 行或超过下述字节上限，均为**未知**。每 contig 最多扫描 256 MiB 参考字节（碱基加换行）——人类 chr1 可容纳——每次分析总计最多 512 MiB，每（规则、参考、BAM）对最多考虑 64 个 `@SQ` contig；摘要按规范化 FASTA 路径缓存，因此被多规则复用的参考（或两种拼写）只读一次。不匹配会点名 contig 和两个摘要，各截断至 12 个十六进制字符。CRAM 头不解析（需参考解码器），因此 CRAM 证据未知。
- `SCI-COUNTS-INT`：`.mtx`/`.mtx.gz`（Matrix Market）输入声明 `real`/`double` 值，且有界条目样本（前 1 MiB 内前 512 个值）含非整数（如 `1.5`）——这是对数归一化或缩放矩阵被送入期望原始计数工具的特征。全整数样本、声明 `integer`/`pattern` 字段或格式错误文件保持静默。刻意**不**检查 `.h5ad`/HDF5：引擎无纯 Rust HDF5 读取器且不引入原生依赖，因此 HDF5 证据未知，检查暂缓。
- `SCI-DB-LOAD`：磁盘上的 `STAR --genomeDir` 基因组索引或 `kraken2 --db` 数据库目录大于规则声明内存（`resources.memory`、旧版 `memory` 简写或 `[defaults] memory`）——这些工具运行时可能加载或内存映射数据库，整个目录是否常驻取决于工具模式（如 `kraken2 --memory-mapping`）。`STAR --runMode genomeGenerate`（构建索引而非加载）、未声明内存、路径未解析、目录不可读/超限或数据库根为符号链接，均为未知。`[resource_groups]` 容量控制并发而非逐规则内存，因此不查询。

静态 `when` 在有效配置下为**与上下文无关的确定假**的规则会跳过，与静态预检相同（issue #263）——默认关闭的可选规则绝不会就其不会读取的数据告警。依赖 `wildcard.`/`{meta.}` 的门禁可能由展开实例满足，绝不在展开前视为禁用。

读取有界：`.fai`、BAM 或 Matrix Market 证据文件最多读取前端 1 MiB（BAM：从 gzip/BGZF 解压 1 MiB；`.fai` 大于窗口为未知），VCF 头在 4 MiB 上限内流式读至 `#CHROM`，每次分析最多 256 个不同证据文件（被多规则复用的参考只读一次；更多文件为未知）、10,000 个 contig 名、512 个 Matrix Market 值，以及最多 100,000 条目/8 层深且不跟随符号链接的数据库遍历（目录内符号链接条目忽略）。`SCI-BAM-M5` 参考读取另有上限：每 contig 256 MiB 参考字节（碱基加换行）、每次分析 512 MiB、每（规则、参考、BAM）对 64 个 `@SQ` contig、每 contig 800 万 FASTA 行、每个缓冲行 1 MiB。文本证据被相关上限截断即为未知，绝非部分判决。每个证据文件先打开并检查**打开句柄**（`fstat`）是否为普通文件——Unix 上打开为非阻塞，因此 FIFO（无写入者会永久阻塞）、设备、目录或悬空符号链接无需读取即为未知，且无 stat 后打开的竞态。非 Unix 目标无可移植非阻塞打开：句柄检查仍拒绝非普通文件，但作为证据提供的 Windows 命名管道可能在检查前阻塞 `open`，此残余未测试（本仓库 Windows 仅源码兼容）。Shell 证据为启发式：声明输入加信息性 `echo`/`printf` 段、shell 注释和输出重定向/标志之外的命令 token——仅被提及的路径不算消费数据。无网络访问、无写入。提交的合成样本位于 `crates/oxo-flow-core/tests/fixtures/sci_data/`，驱动核心集成测试和 CLI `validate`/`dry-run`/`run` 测试。

三个界面均检查**模板**配置：仍含扇出占位符（`{sample}.bam`）的路径不指明具体文件，为未知。证据相对于执行命令主机上的工作流文件目录解析——集群 profile 即提交主机；不检查远程节点——且不相对于 `--workdir`。该主机上不存在的路径为未知。

2026-11 溯源审计固定 51 条规则；对抗样本表现已覆盖全部 55 条规则（四项 #1471 数据检查建议使用提交的合成样本和所引格式规范），其逐规则溯源审计待定。样本表：`crates/oxo-flow-core/tests/scientific_preflight_adversarial.rs`；历史审计：[`docs/superpowers/audits/scientific-preflight-2026-11.md`](https://github.com/Traitome/oxo-flow/blob/main/docs/superpowers/audits/scientific-preflight-2026-11.md)。

#### 8. 队列复现指导（信息性，无代码） {#8-cohort-replication-guidance-informational-no-code}

小队列——包括每组一个样本——常是有意的探索性、先导或案例研究设计，因此引擎**不**对队列规模发出科学检查发现（`SCI-REPLICATES` 被有意降级为文档，issue #1471 范围界定）。复现是否充分取决于检测、生物学问题和声明设计；应由作者检查（并在工作流或 README 记录预期设计），而非依赖自动判决。`SCI-DESEQ2-MIN-REPLICATES` 是唯一狭窄例外：它标记工作流声明总样本少于三个的差异表达规则——检测器统计声明工作流样本，而非每条件生物重复——此时负二项离散估计不可靠；这是工具参数发现，而非一般队列规模判断。
