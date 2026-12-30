# `oxo-flow validate` {#oxo-flow-validate}

!!! info "中文翻译说明"
    本页由 coding agent 直接依据英文原文逐页翻译；命令、代码、路径和诊断标识符保持不变。如语义存在疑问，请以英文原文为准；欢迎提交术语或译文修正。

    [阅读英文原文](https://oxo-flow-docs.invalid/latest/commands/validate/)

验证 `.oxoflow` 工作流文件。检查 TOML 语法、规则定义和 DAG 构建（含环检测）。

---

## 用法 {#usage}

```
oxo-flow validate [OPTIONS] <WORKFLOW>
```

---

## 参数 {#arguments}

| 参数 | 说明 |
|---|---|
| `<WORKFLOW>` | `.oxoflow` 工作流文件路径 |

---

## 选项 {#options}

| 选项 | 短选项 | 说明 |
|---|---|---|
| `--as-include` | — | 作为子工作流片段验证（跳过输入存在性检查、pixi manifest 预检和 DAG 构建；**仍进行环检测**） |
| `--json` | — | 向 stdout 输出机器可读 JSON |
| `--ai` | — | 启用 AI 语义验证 |
| `--verbose` | `-v` | 启用调试级日志（全局） |
| `--quiet` | — | 抑制信息输出——省略版本横幅；`✓` 判决、警告、错误和 `--json` 输出不受影响（已验证：使用 `--quiet` 输出逐字节相同）（全局） |
| `--no-color` | — | 禁用彩色输出，也遵循 `NO_COLOR` 环境变量（全局） |

---

## 示例 {#examples}

### 验证工作流 {#validate-a-workflow}

```bash
oxo-flow validate pipeline.oxoflow
```

---

## 输出 {#output}

### 有效工作流 {#valid-workflow}

```
✓ pipeline.oxoflow — 5 rules, 4 dependencies

  ⚠ Warning: The following input files do not exist:
    - refs/genome.fa
```

`--json` 向 stdout 打印完整结果对象：

```json
{
  "command": "validate",
  "workflow": "pipeline.oxoflow",
  "valid": true,
  "rules": 5,
  "dependencies": 4,
  "errors": [],
  "warnings": [],
  "missing_inputs": ["refs/genome.fa"],
  "optional_skipped": [],
  "metadata": [],
  "metadata_digest": "sha256:4f2c…",
  "environments": [
    {"rule": "align", "backend": "conda", "candidates": ["conda"]}
  ]
}
```

`environments`（issue #1605）为每个有有效环境的规则列出静态选中的后端及完整候选优先级顺序——遵循作者 `prefer`、`[cluster] environment_prefer` 和 `OXO_FLOW_ENV_PREFER`，不探测主机能力。供人阅读的输出以 `environments: backend=N` 摘要及多候选规则的 `<rule>: <selected> (candidates: …)` 行打印相同信息。相比之下，下述静态环境规格预检（issues #848、#1649）使用与 `run`/`env check` 相同的主机感知候选选择，因此不报告未用回退的规格；此摘要本身保持静态。

### TOML 语法无效 {#invalid-toml-syntax}

```
✗ pipeline.oxoflow — parse error in pipeline.oxoflow: TOML parse error at line 15, column 1
```

在 `--json` 下，同一失败报告为 `valid: false`，`errors` 中仅有一个条目：语法/反序列化错误的 `code` 为 `PARSE`，工作流文件不存在时为 `NOT_FOUND`（与 `lint --json` 和 `dry-run --json` 报告相同的代码，因此拼错的路径绝不会被误标为语法问题）。消息携带解析器的细节。

### 循环依赖 {#circular-dependency}

```
  error [E006]: DAG error: cycle detected in workflow DAG: align → sort_bam → align
    hint: check for circular dependencies between rules
✗ pipeline.oxoflow — DAG error: cycle detected in workflow DAG: align → sort_bam → align
```

### 通配符输入无样本域 {#wildcard-input-without-a-sample-domain}

含样本占位符（`{sample}`、`{group}`、`{pair_id}`……）的输入，仅在工作流声明样本域（`[[sample_groups]]`、`[[pairs]]` 或 `sample_pattern`）时才可解析。无样本域时运行会在中途以字面花括号 token 失败，因此 `validate` 将路径报告为缺失而非批准：

```
✓ wildin.oxoflow — 1 rule, 0 dependencies

  ⚠ Warning: The following input files do not exist:
    - {sample}.txt (no sample groups/pairs/sample_pattern declared)
```

`--json` 在 `missing_inputs` 中包含同一条目。该字段是自由文本诊断列表，并非稳定机器接口：条目混合普通路径（文件确实不存在）与尾部带 `(...)` 原因的路径，因此使用方不得精确匹配字符串或按空白拆分——应匹配路径前缀。

输入缺失的可选规则（`optional = true` / `optional = "any"`）**不是**必需缺失输入——执行器会跳过——并在附加 `optional_skipped` 数组中单独分类（同一有效配置和工作目录下，`dry-run --json` 报告相同分类，issue #1646）：

```json
"optional_skipped": [{"rule": "optional_qc", "missing": ["inputs/extra.txt"]}]
```

因此 `missing_inputs` 仅含必需规则路径；同一有效配置和工作目录下，`validate --json` 与 `dry-run --json` 对两个列表一致。分类会感知计划生产者（issue #1667）：如果可选输入由 DAG 中更早、将运行的规则所声明的输出覆盖（精确路径、glob 输入匹配、受保护 shell glob 声明或目录路径；已展开 `{config.*}`；包括同样属于 DAG 生产者声明的 `protected_output`），则该输入可满足，因此在干净树上不会列入 `optional_skipped`。普通 `output` 条目是字面文件路径（`data[1].txt` 绝不会声明 `data1.txt`）；包含 glob 元字符的普通输入是 shell glob 模式（`data[1].txt` 匹配 `data1.txt`；转义为 `data[[]1].txt` 可匹配字面文件名）。语法有效的普通 glob 形状输入（`[1]`、`*`、`?`）不会被 validate/W020 当作字面路径检查：匹配文件计为存在，零匹配 glob 与 dry-run/run 一样是退化情形，因此模式文本绝不会报告为缺失。格式错误的 glob（`ref/[abc`、`ref/a**b`，或包含 `/` 的字符类如 `ref/[/]`/`ref/[a/b]`）不可解析，会被 lint/validate/web/dry-run/run 一致报告为缺失。只有 `protected_output` 声明选择启用 shell glob 匹配；受保护 glob 声明通过模式重叠匹配目录过滤器与 glob 输入（`ref/*.secret` 与 `a*` 和 `ref/a*.secret` 重叠），与优先级无关。该计划期重叠是乐观的（只写入不匹配具体文件的生产者仍可能使 `run` 跳过重叠的可选使用方）；不相交模式被拒绝。被 `when` 跳过、零 scatter 扇出、墓碑删除或自身被可选跳过的规则不满足使用方。被跳过可选链阻塞的非可选规则（#1624）不提供任何输出，因此由其供给的下游可选规则会列入 `optional_skipped`，与 `dry-run --json` 报告一致。验证会只读且静默地读取默认 `.oxo-flow/checkpoint.json`（与 dry-run/run 相同的发现方式）：缺失、损坏、更新格式或外工作流检查点会降级为静态分类且不向 stderr 输出说明（dry-run/run 会打印各自的检查点注记）。其使用方已完成的墓碑规则、保留/墓碑 `Skipped` 状态，以及保留规则已删除的 `protected_output` 副作用，都不满足可选使用方，也不会被重新归类为可选跳过；`ancient` 缺失输入不会使保留的可选规则失效，而已记录的非 ancient 输入缺失则会。保留的 shell glob 声明仅展开为其具体的现存文件，因此已删除的同级文件不会被计入。带模式的 `input = { path = "...", pattern = "..." }` 目录输入（必需或可选）除非目录包含匹配条目（或计划输出匹配该模式），否则视为缺失；匹配目录条目（包括空子目录）的过滤器算作存在。过滤器会展开 `{config.*}`，在文件系统遍历和生产者匹配中均支持 glob 字符类/范围与递归 `**`（任意深度包括零；结尾的 `/**` 既匹配直接文件也匹配嵌套文件，同时要求至少一个组件；以 `/` 结尾的模式匹配目录条目）。递归模式会像 `glob::glob` 一样规范化 `./`、重复的 `/` 和 `/./`，字面前缀（包括方括号转义的字面组件如 `qc[[]1]`）会将遍历剪枝到其子树；会解析为 `..` 的方括号转义拼写（`[.][.]`、`[.].`、`.[.]`）不遍历父目录（只有原始的 `..` 组件才会）。目录输入的路径拼写会规范化 `.`/`./`、重复的 `/` 和 `/./`；相对根目录输入只匹配严格位于其下的相对输出，空展开输入不贡献边或缺失源要求。递归遍历会跟随符号链接目录并进行祖先链循环检测（不同别名各自枚举，循环终止；字面根通过循环别名解析到词法祖先的模式会被完全排除），并带警告（按路径去重，范围为进程生命周期；每个 CLI 命令都是独立进程）跳过不可读的子子树以使可读匹配保留；不可读的字面根不产生任何匹配（快照/收集会报告根读取错误），而非递归模式保留 `glob::glob` 的 stat 语义，因此 `*/` 可以匹配递归 `**/` 跳过的不可读子目录。非递归模式中匹配到的不可读子目录会在清单收集时被跳过，而可读匹配仍会被记录。未过滤目录输入遵循快照分支语义：真实目录必须可列举，指向目录且可 stat 的符号链接按单个条目接受，在普通文件上声明的 `FilePatterns::Dir` 会在 validate/W020、dry-run、就绪度、SourceView 和 run 中视为缺失/被跳过；可列举但不可遍历的目录（例如模式 `400`）仍视为存在，会带警告跳过无法 stat 的子项，并可能记录空清单或不完整清单（尽力而为的变更跟踪）。它同时排除悬空符号链接和非 UTF-8 名称，使它们绝不会被计为存在。包含 glob 元字符的固定目录名（如 `qc[1]`）按字面匹配——没有 `pattern` 的 `FilePatterns::Dir` 也是字面固定目录，缺失时报告缺失源。格式错误的过滤器如 `[abc`、`a**b`，或包含 `/` 的字符类（`ref/[/]`、`ref/[a/b]`）不匹配任何内容，在此处及 dry-run/run 中视为不可解析。远程存储 URI 在本地为未知（绝非缺失）；未知远程输入也会在共享分类中否决 `optional = "any"` 跳过。`validate` 无 `--workdir` 或配置覆盖标志，始终相对于工作流文件目录解析输入；`dry-run --workdir`、`--profile`、`--samples` 和参数覆盖可有意预览不同基础/配置。

### 已声明样本域的通配符输入 {#wildcard-inputs-with-a-declared-sample-domain}

声明样本域（`[[sample_groups]]`、`[[pairs]]` 或 `sample_pattern`）时，`validate` 通过与 `dry-run`/`run` 相同的展开和就绪流程绑定每个 `{sample}` 类输入，再在 `missing_inputs` 报告每个不存在（且无其他规则生产）的具体路径：

```
✓ wild.oxoflow — 1 rule, 0 dependencies

  ⚠ Warning: The following input files do not exist:
    - inputs/A.txt
    - inputs/B.txt
```

退出仍为 0，因为 `validate` 界面的缺失输入为警告——与上述字面路径契约相同。同一有效配置/工作目录下，`dry-run --json` 在自身 `missing_inputs` 字段报告相同必需列表（及相同 `optional_skipped` 分类），因此 CI 门禁可在 `run`——以及现在 dry-run——硬失败（缺少必需源输入时非零退出，措辞与 `run` 相同）前捕获不可生产输入。

“由其他规则生产”通过**完全展开工作流**判断，使用与 `dry-run`/`run` 相同的计划期机制——样本组、样本对、`scatter` `values`/`values_from`、`[[values]]`、`sample_pattern`/`pairs_pattern` 和 `expand_inputs` 注入——再对照实例实际声明的具体输出。声明 `output = ["analysis/{sample}.stats.txt"]` 的生产者，**仅当 `sampleA` 是声明域实例时**才满足 `analysis/sampleA.stats.txt`；域外名称（`analysis/sampleZ.stats.txt`）或无法展开的域会报告缺失。目录输入（`qc/`、无扩展名路径或声明的 `{ path = ..., pattern = ... }` 输入），只要上游生产输出位于该目录下即满足（有 `pattern` 时匹配）——与 DAG 推断依赖边使用相同目录匹配，因此新工作目录不会误报已生产目录。使用方在输入目录下自身写回输出不参与目录满足，除非上游也声明该路径（共享输出仍满足）。相同展开会物化 `expand_inputs` 条目，因此 `genomes = ["hg19", "hg38"]` 上缺失的具体引用 `refs/{r}.fa` 会被 `validate` 报告、`lint` 标记（W020）、dry-run 列出。此保守判决有意为之：无法证明可生产的路径绝不静默，因此声明域可展开时，`validate`、`lint`、dry-run 报告相同缺失集。

域完全无法展开时——例如 `sample_pattern` 无匹配文件——各预览按设计分歧：`dry-run` 和 `run` 以展开错误退出；`validate` 保持警告契约并报告保守缺失集（未解析域模板带 `data/{sample}_R1.txt`，原因标注为 `declared sample domain binds no value`）；lint 标记具体不可生产输入（W020）并发出展开警告，不硬失败。这使数据挂载前 `validate` 和 `lint` 仍可用。

### 未绑定通配符与越界输入/输出（validate 中呈现 W024/W034） {#unbound-wildcard-and-out-of-range-inputoutput-w024w034-surfaced-in-validate}

规则使用工作流无来源声明的通配符（无 `[[sample_groups]]`、`[[pairs]]`、`sample_pattern` 或 `[[values]]` 条目却 `output = ["out/{sample}.txt"]`）时，花括号 token 在运行时 shell 或输入路径中保持**字面**——输出路径中 `run` 在派生前拒绝规则。lint 发出 `W024` 警告；作为推荐 validate → dry-run → run 路径首门禁的 `validate` 现在呈现相同 [W024](../reference/glossary.md#diagnostic-codes) 诊断，绿色 validate 不再隐藏无法运行的工作流。措辞按界面区分（输出路径 = 派生前硬失败；输入路径或 shell = 字面文本），通配符名匹配 `[config]` 键时给出可能拼写错误提示。Shell `${VAR}` 参数展开不是引擎通配符，不报告（shell 界面复用执行期门禁的 shell 感知扫描——见 [`lint`](lint.md)）；同命令中真实裸 `{sample}` 仍会报告：

```
✓ p.oxoflow — 1 rule, 0 dependencies

  warning [W024]: wildcard '{outdir}' has no declared source — it appears in an output path, which `run` rejects before spawning (output paths can never keep a literal placeholder); declare the source or remove it (rule: probe)
    hint: declare a source for the wildcard (sample_pattern in [config], [[sample_groups]], [[pairs]], or a [[values]] table), or remove the placeholder. `outdir` is declared under [config] — did you mean `{config.outdir}`?
```

[W034](../reference/glossary.md#diagnostic-codes) 出于相同可运行性原因呈现：越界 `{input[9]}`/`{output[9]}` 或规则未声明的命名键会渲染为字面花括号文本，并在执行期占位符门禁失败。

警告保持退出码 `0`——仅错误失败（共享 CLI 退出码契约见 [`run`](run.md#exit-codes)）。`validate` 自身范围限于 `W024`、`W034`、`SCI-AGG-RACE`（可运行性），以及数据检查建议 `SCI-REF-NAMING` / `SCI-BAM-M5` / `SCI-COUNTS-INT` / `SCI-DB-LOAD`（本地证据；见下文）。错误——包括 [E005](../reference/glossary.md#diagnostic-codes) 未定义配置变量和 [E018](../reference/glossary.md#diagnostic-codes) 裸 `when` 标识符——始终会被报告；`W030`（格式错误的 `regex_extract`）和 `W048`（格式错误的 `json_value`）是 `lint` 警告，同时会在计划期使 `run`/`dry-run` 失败。完整最佳实践扫描仍由 [`lint`](lint.md) 负责，`warnings` 数组仅含可运行性警告和非阻断数据建议。运行时相应未绑定占位符 WARN 按（实例、占位符）发出一次：一个实例内多个渲染点（输出模式 + 命令）合并为一行——即问题报告者看到的双重打印——但每个扇出实例仍各记一行，因为消息点名展开实例（`step1_lane_L1`）而非模板规则。

规则未声明任何内容的引擎保留占位符（`{log}`、`{memory}`、`{chunks}`）强于这些警告：即下文说明的 E024 **错误**。

### 元数据契约发现（`META-*`） {#metadata-contract-findings-meta-}

工作流声明 `[workflow.metadata_schema]`（或 `metadata_file` 表违反重复 ID 等内置规则）时，`validate` 评估契约并报告稳定、行级 `META-*` 发现——完整码表和字段语义见[元数据契约参考](../reference/workflow-format.md#metadata-contract-workflowmetadata_schema)。无声明 schema 时表为自由形式：内置重复 ID 和样本对冲突发现为**警告**，升级前工作流仍验证通过；schema 驱动检查不运行。发现位于 `--json` 输出的专用 `metadata` 数组（**不**重复进 `errors` / `warnings`）；供人阅读的输出每个发现恰好一行：

```
  error [META-002]: required column 'batch' has no value for id 'S2'
    hint: fill in 'batch' for this row, or drop it from [workflow.metadata_schema] required_columns
✗ cohort.oxoflow — 1 validation error
```

每个发现带 `code`、`severity`（`error` / `warning`）、`row`（数据行从 1 开始，表级发现和内联 `[metadata]` 行为 `null`）、`column`、`id`、`message`、`suggestion`；数组按 `(code, row, column, id)` 排序，跨运行字节稳定。错误发现设 `"valid": false` 并退出 `1`；警告报告后保持退出 `0`。声明是严格度开关：无 `[workflow.metadata_schema]` 时每个非覆盖发现为警告；有则为错误。`coverage` 另决定域缺口（`META-009` … `META-011`）关闭、警告（默认）或错误。文档还带 `metadata_digest`——契约加有效行的规范摘要（`run` 记录到检查点来源证明；工作流无 `metadata_file`、无 schema 且无内联行时为 `null`）。`--as-include` 跳过契约（片段不拥有父队列表）。

### 聚合竞争（validate 中呈现 SCI-AGG-RACE） {#aggregation-race-sci-agg-race-surfaced-in-validate}

规则跨样本、样本对、`[[values]]` 或 `output_pattern` 维度扇出，而声明输出**未以该维度为键**时，每个展开实例写同一具体路径——实例竞争或重复执行 N−1 次。该形状可静态检测（无需展开），`validate` 现在用与 [`dry-run`](dry-run.md#scientific-preflight) 相同的检测器和代码报告，使首个门禁不再放行会在运行时崩溃或损坏结果的工作流：

```
✓ agg.oxoflow — 1 rule, 0 dependencies

  warning [SCI-AGG-RACE]: rule fans out per the sample domain — no {sample}/{group} wildcard keys the outputs: … (rule: multiqc)
    hint: if the fan-out is unintentional … for a genuine per-element rule, key the outputs by that dimension's wildcard …
```

`--json` 在 `warnings` 中携带相同发现。警告保持退出 `0`——它指出设计缺陷，而非解析/DAG 错误——`--as-include` 跳过，因为独立片段不声明父工作流扇出域。`dry-run` 仍打印完整科学预检；validate 呈现的静态规则中，仅此可运行性相关代码加下述数据检查建议。

### 数据检查建议（SCI-REF-NAMING / SCI-BAM-M5 / SCI-COUNTS-INT / SCI-DB-LOAD） {#data-inspecting-advisories-sci-ref-naming-sci-bam-m5-sci-counts-int-sci-db-load}

从文件加载工作流时，`validate` 还运行[科学预检目录](../reference/diagnostics-engine.md#7-data-inspecting-advisories-issue-1471-waves-12)中的四项**建议性**数据检查：

- `SCI-REF-NAMING`——同一规则使用的参考 FASTA `.fai` 与 BAM `@SQ` 或 VCF `##contig` 在规范染色体拼写上不一致（`chr1` 对 `1`）。
- `SCI-BAM-M5`——BAM 头 `@SQ` 行的 `M5` 校验和与声明参考 contig 的 MD5 不一致（SAM/htslib `samtools dict` 约定：去除可打印 ASCII（`0x21`–`0x7E`）之外所有字节后取大写碱基），不区分大小写。仅比较标签格式良好且参考 `.fa` + `.fai` 可读的 contig。索引偏移通过**廉价归属启发式**——必须非零且前一字节为换行——拒绝行中陈旧或手改偏移，但不能证明偏移始于记录（行对齐陈旧偏移也以序列行换行为前导）。每 contig 最多扫描 256 MiB 参考字节（碱基加换行）和 800 万 FASTA 行，每次分析 512 MiB、每对 64 个 contig，每行最多缓冲 1 MiB；超过上限均为未知。
- `SCI-COUNTS-INT`——`.mtx` 输入的 `real` 值样本为非整数（对数归一化矩阵被送入计数工具）。
- `SCI-DB-LOAD`——STAR 基因组索引或 Kraken2 数据库目录大于规则声明内存。

它们只读本地证据：有界头/元数据读取、上述受限参考校验和，以及不跟随符号链接、条目有上限的目录遍历；无网络、无写入。证据文件先打开并检查**打开句柄**（`fstat`）是否为普通文件；Unix 打开为非阻塞，因此 FIFO 不会阻塞。Windows 命名管道证据读取**不受**该非阻塞防护覆盖（非 Unix open 无可移植非阻塞标志，且本仓库 Windows 仅源码兼容）；此残余未测试。证据缺失、含占位符、截断、非普通文件（FIFO/设备）或格式错误时**无发现**（未知绝不失败），因此无数据检出时当前 `validate` 输出保持字节相同；静态 `when` 为与上下文无关确定假的规则按静态预检跳过（通配符/meta 依赖门禁会求值，不跳过）。Shell 证据为启发式——仅被 echo/注释/重定向的路径不算消费数据——证据相对于工作流文件目录解析（集群 profile 为提交主机），而非 `--workdir`。每发现均为**警告，退出 `0`**——这些检查天然易误报，绝不作为契约反馈阻断。`--json` 放入同一 `warnings` 数组；`--as-include` 跳过，因为片段相对证据路径锚定片段文件，而非最终宿主工作流。

---

## 说明 {#notes}

- 成功退出 `0`，失败退出 `1`
- 验证 TOML 解析、规则语义和 DAG 构建
- 缺失输入文件报告为警告（非错误）。规则声明的环境规格文件（本地 `conda`/`mamba` YAML 或 `pixi` manifest），对当前主机竞争候选进行存在性/依赖检查并报告错误 [E019](../reference/glossary.md#diagnostic-codes)（`prefer`/操作员偏好下首个主机可用候选，或均不可用时的每个合格候选；不报告未用回退，issue #1649）——缺失或空环境文件会在运行时阻止每个需要它的规则；`--as-include` 跳过输入存在性检查、静态环境规格预检和 DAG 构建，但仍进行环检测（环是语义错误，不是缺文件）。仅当声明静态可检查规格文件时，`validate` 才探测后端可用性以决定竞争候选（单候选规格或纯容器工作流不探测）
- `[wildcard_constraints]` 条目用与展开引擎相同助手编译——无法编译的模式呈现为错误 [E020](../reference/glossary.md#diagnostic-codes)（对程序化构造配置的纵深防御；TOML 解析工作流已在解析时以配置错误失败）
- 输入/输出模式带 Snakemake 风格内联通配符约束（如 `{sample:[A-Z]+}`）呈现为错误 [E021](../reference/glossary.md#diagnostic-codes)——引擎通配符语法仅为 `{name}`，花括号组会保持字面而非展开；将正则移至 `[wildcard_constraints]`
- 无可运行命令的规则——`shell` 缺失/空/仅空白且无非空 `script`——呈现为错误 [E022](../reference/glossary.md#diagnostic-codes)。`E002` 无法捕获 `shell = ""`，因为字段存在，但引擎运行时会跳过此规则；此门禁使丢失 Nextflow `script:` 块的 `import` 大声失败，而非产出验证通过却什么都不做的工作流。`transform` 规则豁免（命令位于 `transform.map`/`transform.combine`）
- 静态退化扇出域呈现为错误 [E023](../reference/glossary.md#diagnostic-codes)，而非验证通过后规划零实例（或字面占位符）：空 `[[rules.scatter]]` 值域或空 scatter `variable`；`transform` 规则 `split.by` 空/缺失、无 split 来源、`split.values_from` 解析为空列表，或 `split.n` 为零、负数、非整数或超过 100,000 实例展开上限。数据依赖空值——`sample_pattern`/`split.glob` 零匹配，或 CLI `--arg` 仍可提供的 `config.<key>`——按设计为计划期（`run`/dry-run）失败，因此数据未挂载时 `validate` 和 `lint` 仍可用。空 `[[sample_groups]]` `samples` 列表有意为**警告**（W042）而非 E023：队列可在运行时用 `--samples @sheet.tsv` 提供，`validate` 不接收 samples；无域绑定时 `run`/`dry-run` 仍失败关闭
- 在当前界面永远无法替换的引擎保留占位符呈现为错误 [E024](../reference/glossary.md#diagnostic-codes)：无 `log =` 的 `{log}`/`{log[0]}`，N > 0 的 `{log[N]}`（即使声明 `log =` 也仅渲染 `{log}`/`{log[0]}`），无内存的 `{memory}`，transform combine shell 之外的 `{chunks}`，或无来源可提供的 `{values.<name>}` 引用——非声明 `[[values]]` 表、样本对/组元数据列或 `sample`/`group`、`input_groups` 键，或实际消费该生产者的规则上发现的 `output_pattern` 通配符（命名空间形式从规则扇出组合解析）。**scatter 变量不绑定命名空间形式**——scatter 仅展开通配符占位符，因此 `{values.<scatter_variable>}` 为 E024，而裸 `{scatter_variable}` 有效。同理，`envvars` 值、字符串参数值和 `benchmark` 路径绝不接受 values 命名空间展开，因此即使声明 `[[values]]` 表或扇出绑定在命令界面提供该名称，`{values.<name>}` 仍为 E024 **（执行器在这些界面仅展开裸通配符键）。与可能为合法 shell 花括号程序（如 `awk '{print $1}'`）因而保持字面的裸 `{name}` 不同，命名空间形式总是引擎语法；仅当**无**绑定来源时标记，`--as-include` 跳过此父依赖子类，因为片段可能引用宿主工作流声明的绑定。非展开界面变体（`envvars`/参数/`benchmark`）与保留 token E024 一样，在片段中仍生效：无宿主声明可绑定。扫描覆盖执行期门禁实际检查的界面——shell、脚本路径、钩子、`log`/`benchmark`、transform map/combine shell——加 `envvars` 值、引用的字符串参数、由 `{input}`/`{input[i]}`/`{input.<key>}` 插值的输入模式，以及输出路径（绝不进行占位符渲染，因此声明无法修复）。`when` 条件绝不标记；输入模式仅在渲染命令插值它时标记。与保留 token 同名的扇出通配符（scatter 变量、`[[sample_groups]]` 元数据列、`[[pairs]]` 键、`[[values]]` 表、sample/pairs-pattern 捕获）在展开时绑定并抑制 E024——但仅当规则扇出的**每个**组合都绑定它：仅在部分 `[[sample_groups]]` 或 `[[pairs]]` 条目声明的元数据列，不会对缺少它的实例豁免（豁免跟随实际物化组合，含逐规则 `when` 过滤）。`run`/`dry-run` 在构建 DAG 前以计划期门禁应用相同检测器。`strict_placeholders` 逃生口仍控制执行：`[engine] strict_placeholders = false` / `OXO_FLOW_STRICT_PLACEHOLDERS=0` 将计划期门禁降为警告，执行器门禁也保持仅警告——但**输出路径**中的裸保留 token 仍被输出路径门禁拒绝，因此计划期门禁对此失败关闭
- 解析路径不存在的声明 `script` 文件呈现为错误 [E025](../reference/glossary.md#diagnostic-codes)。候选为执行器实际运行文件——裸首 token，或解释器引导声明的脚本参数（`python scripts/x.py`、`bash scripts/x.sh`、`/usr/bin/env python scripts/x.py`，含 `/usr/bin/python3`、`python3.11` 等带路径或版本后缀解释器）——在 `{config.*}` 展开后相对于工作流目录解析。独立值解释器标志（`python -X utf8`、`bash -o pipefail`、`perl -I lib`、`julia --threads auto`、`ruby --dump insns`、`Rscript --encoding UTF-8`、`bash --rcfile file`、`env -u NAME`）连值消费；普通 `R` 的 `--file=FILE`/`-f FILE` 指明脚本本身（`Rscript` 不支持这两种形式；`Rscript --file FILE` 将 `FILE` 视为位置脚本）；内联代码/模块形式（`bash -c`/`-lc`、`python -c`/`-Bc`/`-m`、`perl -e`/`-ne`）无脚本文件可查；首 token 带路径且与解释器基名相同（`scripts/R`、`scripts/env`）时，除非路径看似解释器位置（含 `bin`/`shims` 组件或 `/opt` 路径），否则视为裸脚本路径。运行时同一脚本参数在解释器引导声明中锚定工作流目录（解释器前缀和参数不变），因此验证路径也是执行路径。shell 展开 token（`$PWD/…`、`~/…`、`$VAR`、反引号、未加引号通配符）和无法识别脚本文件的形式（`python -m module`）跳过而非猜测；shell 引号包裹或转义的字面路径（含空格和括号）作为单一词解析并按静态路径检查（`$`、反引号和 `{...}` 占位符即使在引号内仍为动态）。`scratch = true` 规则豁免，因为其相对脚本锚定运行工作目录；这些均无法从工作流目录判断。提及通配符的 `when` 门禁不视为静态跳过（其判决逐实例），与 `lint` W045 一致。严重性理由与 E019 相同：缺失静态脚本会确定性阻止规则，引擎此前直到运行时才发现为解释器“无法打开文件”错误。`lint` 将同一条件报告为警告 [W045](../reference/glossary.md#diagnostic-codes)；`--as-include` 像 E019/W020 一样跳过，`test --deep` 将其留给工作目录感知的 D001 深检查
- 有歧义或无效环境后端规格呈现为错误 [E026](../reference/glossary.md#diagnostic-codes)：规则有效环境（或 `env_groups`/`[defaults].environment`/`[[references]]` 环境）声明多个可运行后端却无非空 `prefer = [...]` 顺序，`prefer` 条目未知或重复，`prefer` 列表未命名任何声明后端（且非 `system`），`modules` 与其他后端组合，或操作员偏好（`OXO_FLOW_ENV_PREFER` / `[cluster] environment_prefer`）排除了规则声明的所有后端。`run`/`dry-run` 以计划期门禁应用相同检查，因此 `validate` 与执行不会矛盾。声明 `gpus` 而**静态**选中后端（作者 `prefer` 或操作员偏好，无主机探测）非 docker 时为错误 `E002`；主机能力回退至非 docker 后端被 `run`/`dry-run`/`cluster submit` 的主机感知计划门禁及锁生成/`run --locked` 拒绝，使 `validate` 的 GPU 选择检查保持主机无关（pixi manifest 预检另用共享主机感知候选选择）
- 超出范围或非整数的 `[ai] max_retries` 或无效的 `[ai] temperature` 呈现为错误 [E027](../reference/glossary.md#diagnostic-codes)：轮数预算必须是 0-100 整数，采样温度必须是 0-2 的有限数字；负的轮数预算过去会回绕为极大的无符号预算，解析时检查现在会在任何命令使用该值前拒绝它及超过 100 的值。解析为 `0` 的工作流仍发起一次提供商调用——CLI 将其钳制为一轮
- 工作流目录下已存在的具体（非通配符）声明输出路径，若为绝对目标或含 `..` 目标的符号链接，在 stderr 和 `validate --json` 的 `warnings[]` 中呈现警告 [W046](../reference/glossary.md#diagnostic-codes)（退出 0）。本地 CLI/Slurm 验证仅在目标存在时跟随链接（悬空目标作为缺失声明输出失败）；传输归档提取（bundle 提取、`oxo-flow pull`、Web 远程集群拉取）拒绝绝对/`..` 链接目标并使整个提取失败，Web 文件 API 绝不跟随符号链接。警告指明输出、目标、策略和修复（写普通文件 / 复制或 reflink，或仅关心传输时使用无 `..` 的相对树内符号链接）。检查有意限于词法上位于工作流目录内的路径（无绝对输出、无 `..`、无中间符号链接遍历）；绝对和 `..` 声明输出路径绝不为 W046 检查。这些路径归格式诊断：`..` 输出路径使 `validate` 以错误 E009 失败，绝对输出路径产生 `lint` 呈现的格式警告 W017——`validate` 不在 warnings 中呈现 W017。通配符和 `output_pattern` 模板（如 `results/{sample}.bam`）、`scratch = true` 规则（相对输出锚定运行期临时目录）和新运行创建的符号链接不由 `validate` 检查——规则完成输出验证和传输边界报告它们。`--as-include` 像 E010/W020 一样跳过基于文件系统的检查；见[符号链接输出策略](../how-to/run-on-cluster.md#symlink-outputs-policy)
- 相对路径相对于工作流文件目录解析——与运行基础规则相同——因此从其他目录调用时警告仍准确。包括静态环境规格预检：`pixi = "envs/x.toml"` 或 `conda = "envs/qc.yaml"` 在 `<workflow dir>/…` 检查，绝不针对调用 CWD
- 此处不验证环境和工具——静态规格文件检查仅确认竞争候选的声明文件存在且 conda/mamba 依赖列表非空，不确认后端二进制文件已安装或环境可解。环境验证请使用 [`oxo-flow test --deep`](test.md#deep-checks-deep)（检查环境定义文件 [D002](../reference/glossary.md#diagnostic-codes) 和 PATH 中的二进制文件 [D003](../reference/glossary.md#diagnostic-codes)）或 `oxo-flow env check`
- `run` 前先 `validate`，尽早捕获错误而不消耗计算资源
- [`lint`](lint.md) 共享 `validate` 的格式/DAG 检查与元数据契约，但不是严格超集
