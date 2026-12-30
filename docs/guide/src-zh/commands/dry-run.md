# `oxo-flow dry-run` {#oxo-flow-dry-run}

模拟执行而不运行任何命令。它展示执行计划、规则顺序和展开后的 shell 或 script 命令；存在检查点时，还预测**实际增量计划**：哪些规则会重跑、哪些会级联下游、哪些保持受保护。

---

## 用法 {#usage}

```
oxo-flow dry-run [OPTIONS] [WORKFLOW] [KEY=VALUE]...
```

`plan` 是 `dry-run` 的别名——`oxo-flow plan [OPTIONS] [WORKFLOW] [KEY=VALUE]...` 在标志层面字节等价。文档使用执行 **plan** 这一词汇（本页的“Plan:”标题、`--json` 检查点预览的 `plan` 数组）；现在子命令名称也与该词汇一致。

`dry-run` 接受与 `run` 相同的配置输入——`--arg`、尾部 `KEY=VALUE` 覆盖、`--profile`、`--rerun` 和 `--resume-failed`——并使用完全相同的机制预测执行集。预览还会镜像执行器的新鲜度门禁：没有检查点条目但输出已是最新状态的规则会被预测为跳过，与 `run` 的跳过方式一致。

---

## 参数 {#arguments}

| 参数 | 说明 |
|---|---|
| `[WORKFLOW]` | `.oxoflow` 工作流文件路径。**可选**——未指定时自动发现：(1) 当前目录 `main.oxoflow`，(2) 当前目录字母序第一个 `*.oxoflow` 文件。 |
| `[KEY=VALUE]...` | 尾部位置参数直接配置覆盖——接受与 `run` 相同的形式（`KEY=VALUE`、`--KEY=VALUE`，以及仅限声明键的 `--KEY VALUE`；见 [run](run.md)）。命令标志必须位于覆盖参数**之前**。 |

---

## 选项 {#options}

| 选项 | 简写 | 说明 |
|---|---|---|
| `--target` | `-t` | 仅运行指定目标规则或声明输出产物及其依赖（可重复；精确规则名、精确输出或规则名前缀）。多个规则产出的共享输出属于歧义错误 |
| `--module` | — | 运行一个 include 模块及其声明输入的生产者（可重复；与 `--target` 取并集）。模块名为 include 的 `name` 字段或文件 stem |
| `--samples <LIST>` | — | 与 [`run`](run.md#options) 语义相同：`@path` **替换**工作流样本，`+@path` **追加**（同名组合并、新组添加），按给定顺序应用；名称**过滤**（工作流无样本时则**声明**），`first:N`（试点）和 `ready`（入口输入完整的样本）**过滤**。过滤在每次表操作后应用并取**并集**。可重复、逗号分隔 |
| `--workdir <DIR>` | `-d` | 相对路径基于此目录解析（默认：工作流文件目录） |
| `--profile <NAME>` | — | 从 `profiles/<NAME>.toml` 加载执行配置——与 `run` 的合并语义**相同** |
| `--resolve-placement` | — | 当集群路由的 `--profile` 的有效 `[cluster]` 带 `[cluster.placement]` 时，执行一次只读调度器探测（受 `probe_timeout` 限制），并为每条计划规则打印预期的分区/节点选择近似预览（JSON `placement.resolved[]`）。规则按数组签名静态分批，上限为 `min(max_array_size, max_submitted)`；不模拟每轮配额、运行时 `when`、结算时机和跨规则在途竞争（实际运行可能以不同方式拆分块）。绝不提交或修改调度器状态；默认 dry-run 完全不探测 |
| `--arg <KEY=VALUE>` | — | 设置工作流配置值（覆盖 `[config]` 默认值）。可重复 |
| `KEY=VALUE`… | — | 尾部位置参数直接配置覆盖（`KEY=VALUE`、`--KEY=VALUE`、`--KEY VALUE`）——与 `run` 形式相同；命令标志必须位于它们之前 |
| `--rerun` | — | 预览 `run --rerun`：执行集中每条规则被强制（`when`-false 规则仍跳过） |
| `--resume-failed` | — | 预览 `run --resume-failed`：失败规则重跑，已完成规则保持跳过 |
| `--verify-outputs` | — | 预览严格输出验证（`run --verify-outputs` / `resume` 默认）：只读验证检查点已完成规则的记录输出清单，并报告哪些规则（及其已完成下游）会重新执行。绝不修改检查点或输出。`--rerun` 与 `run` 一样绕过验证 |
| `--skip-ref-build` | — | 跳过自动参考/索引构建（假定已预构建）——否则预览列出运行将执行的构建（输出缺失、来源较新，或定义/来源/配置指纹变化） |
| `--cache-dir <PATH>` | — | 缓存环境设置状态的目录——为 run→dry-run 逐一转写而接受（预览不读环境缓存，因此忽略）。覆盖参数后错放 `--cache-dir` 会得到与 `run` 相同的顺序提示 |
| `--ai` | — | 启用 AI 工作流分析 |
| `--ai-max-retries <N>` | — | 调用失败时 AI 分析的最大尝试次数（默认：1；仅重试失败调用；0-100 整数，超出范围的值在参数解析时被拒绝）。它限制本命令的**分析**尝试——[`template`](template.md#options) 上生成侧 `--ai-max-retries`（默认 10，限制编排轮次）是独立参数（完整双契约说明见 [`run`](run.md#options)） |
| `--verbose` | `-v` | 启用调试级日志 |
| `--quiet` | — | 抑制信息性输出——省略版本横幅；计划预览及汇总仍打印（已验证：输出与 `--quiet` 字节一致） |
| `--no-color` | — | 禁用彩色输出（同时遵循 `NO_COLOR` 环境变量） |

---

## 科学预检 {#scientific-preflight}

每次 dry-run 都会对工作流设计执行确定性、有证据支持的科学检查，并打印发现（例如 `SCI-VQSR-COHORT`、`SCI-MUTECT2-TUMOR-ONLY`）。使用 `--ai` 时，发现还会传给模型进行通俗解释。

`SCI-FEATURECOUNTS-STRAND` 检查仅在 featureCounts 被实际**调用**（作为命令词）且没有链特异性标志时触发——仅将 `.../featurecounts` 输出*路径*传给另一工具的规则保持沉默。配置声明 `strandedness = "unstranded"` 时也保持沉默，因为此时默认的 `-s 0` 是有意为之。其建议由证据驱动：在设置 `-s 1`/`-s 2` 前，先用 RSeQC `infer_experiment.py` 或样本表的 strandedness 列确定链特异性。

`SCI-AGG-RACE` 检查标记这样的聚合规则：其输入/输出/shell/when、`expand_inputs` 模式或作者编写的 transform 阶段（`transform.map` / `transform.combine.shell`）激活了扇出维度——`{sample}` / `{group}`、配对通配符、`[[values]]` 表名或 `output_pattern` 生产者的新通配符——但声明输出**未以该维度为键**（检查按维度进行）。展开为每个扇出元素创建一个实例；未按维度区分键的实例会烘焙**相同**具体输出路径：并发时会竞争，顺序执行时会重复工作 N−1 次。检查按维度进行，因此输出带某一维度通配符（如 `{pair_id}`）而另一活跃维度（如 `expand_inputs` 引用的 `[[values]]` 表）未区分键的规则仍会触发——警告列出每个未区分键的维度。修复方法是采用文档中的聚合写法（通过 `variables`/`expand_inputs` 绑定维度，使规则成为单实例），或为真正的逐元素规则用维度通配符为输出加键。检测器镜像引擎扇出语义，因此完全加键规则、`input_groups` 规则、`output_pattern` 生产者、按生产者新通配符加键的使用方和被 `when` 关闭的规则保持沉默。检查无需展开上下文，因此 [`validate`](validate.md) 也会报告相同 `SCI-AGG-RACE` 发现（警告，退出 `0`），无需先运行 dry-run。

Dry-run 还打印四项**仅供参考**的数据检查：`SCI-REF-NAMING`（参考 `.fai` 与 BAM `@SQ`/VCF `##contig` 染色体拼写）、`SCI-BAM-M5`（BAM `@SQ M5` 校验和与声明参考 contig 的 MD5）、`SCI-COUNTS-INT`（采样值非整数的 `.mtx` 矩阵）和 `SCI-DB-LOAD`（STAR/Kraken2 数据库目录大于规则声明内存）。它们以只读方式读取有界本地证据；当证据缺失、不可读、截断、非普通文件或格式错误时，检查**不产生发现**。静态 `when` 被判定为 false 的规则像静态预检一样跳过（依赖通配符/meta 的门禁会评估而非跳过）；仅回显或注释的路径不算证据。证据相对于执行主机（集群配置为提交主机）上的工作流文件目录解析，而非 `--workdir`。这些检查绝不改变退出码，也绝不作为 AI 契约失败反馈。证据来源、边界和未知语义见[数据检查建议](../reference/diagnostics-engine.md#7-data-inspecting-advisories-issue-1471-waves-12)。

```bash
# A 2-sample pilot of a VQSR workflow fails for scientific reasons —
# the preflight says so before any compute is spent
oxo-flow dry-run pipeline.oxoflow --samples first:2
```

## 样本就绪度 {#sample-readiness}

每次对样本作用域工作流的 dry-run 都会报告**哪些样本的入口输入已经完整**、哪些仍在等待数据——适用于测序中心分批交付 FASTQ 文件的增量数据到达场景：

```console
$ oxo-flow dry-run pipeline.oxoflow
Plan: would run: 100 | skip: 0 | completed: 0 (DAG size: 100)
Sample readiness: 87/100 complete, 13 waiting
    ⏳ NA12891 (missing: data/NA12891_R2.fastq.gz)
    ⏳ NA12892 (missing: data/NA12892_R2.fastq.gz)
    … and 11 more waiting
```

规则按样本判断：

- 只要样本的全部外部输入都存在，该样本即为**就绪**。外部输入是规则输入（通配符和 `{config.x}` 展开后）中不由工作流自身产生的部分；中间产物由 DAG 负责，绝不检查。规则在 `protected_output` 中声明的文件也算作工作流生产——规则可以只在那里声明昂贵的次级产物（有意不列入 `output`），而下游 `expand_inputs` 使用方在运行中读取它们，因此这些产物不算“缺失”。
- 可选规则（`optional = true` / `optional = "any"`）不阻塞就绪度——执行器仅在规则运行时其输入仍然缺失时跳过它们。计划期分类（由 `dry-run` 和 `validate --json` 共享）按拓扑顺序评估规则：可选输入在磁盘上存在**或**由计划中更早、将运行或保留输出的规则所声明的输出覆盖（精确路径、glob 输入匹配、受保护 shell glob 声明或目录路径；已展开 `{config.*}`；issue #1667），即视为可满足。普通 `output` 条目是字面文件路径：`data[1].txt` 仅匹配该确切文件名，绝不会声明 `data1.txt`。包含 glob 元字符的普通输入仍是 shell glob 模式——`input = ["data[1].txt"]` 匹配 `data1.txt`，而不是字面文件 `data[1].txt`（要匹配字面名称请转义为 `data[[]1].txt`）。只有 `protected_output` 声明选择启用 shell glob 语义（`ref/*.secret`），它们也是 DAG 生产者声明，因此无论规则名或 `priority` 如何，生产者都会排在其使用方之前；受保护 glob 声明可满足具体/glob/目录输入，通过模式重叠匹配目录过滤器与 glob 输入（`ref/*.secret` 与 `a*` 或 `ref/a*.secret` 重叠），而不相交的拼写不匹配（issue #1668）。这种重叠是乐观的计划期可满足性，并非具体文件的保证：声明 `ref/*.secret` 但之后只写入 `ref/a.secret` 的生产者，可能让重叠的 `ref/b*` 使用方在预览中看起来可满足，而 `run` 会检查实际文件并跳过它；不相交模式仍被拒绝。普通 glob 形状输入（`data[1].txt`、`data*.txt`）是 shell glob 模式而非字面路径；validate/W020 不会把语法有效 glob 的模式文本标记为缺失，而格式错误的 glob（`ref/[abc`、`ref/a**b`）会被 lint、validate、dry-run 和 run 一致报告为缺失。只有磁盘上仍然存在的输出才计入最新/保留或新跳过规则；保留的 shell glob 声明会展开为其具体的现存文件，因此存活的同级文件绝不会为已删除文件计入，已删除的 `protected_output` 不满足使用方。保留/墓碑 `Skipped` 也会优先于可选缺失输入，除非某个已记录的非 ancient 输入缺失（清单失效）；`ancient` 输入不会使保留规则失效。被 `when` 跳过、零 scatter 扇出、墓碑删除或自身被可选跳过的规则——以及被跳过可选链**阻塞**的非可选规则（#1624）——不满足使用方，因此由被阻塞规则供给的下游可选规则也归类为 `SkippedOptional`；被阻塞的非可选规则在计划中显示为 `skip`，原因为 `blocked by skipped optional upstream '<root>'`（机器标签 `skip-blocked-optional-dependency`）。执行器在新鲜度之前运行可选输入门禁，因此输出仍新鲜但可选输入缺失的可选规则也是 `SkippedOptional`，而非 `skip-fresh`。输入真正缺失（无计划生产者）的可选规则归入 `optional_skipped`（`[{"rule": "...", "missing": ["..."]}]`）而不是 `missing_inputs`，预览计划将它们标记为 `[skip: optional inputs missing]`，因此对于具体计划生产者，干净树与 `run` 一致（受保护 glob 重叠是乐观的；见上文）。带模式的 `input = { path = "...", pattern = "..." }` 目录输入仅当目录包含匹配条目（或计划输出匹配该模式）时才满足；匹配目录条目（包括空子目录）的过滤器算作存在，而没有匹配条目的目录对必需规则和可选规则同样视为缺失，覆盖 dry-run、validate/W020、就绪度、运行预检和执行器可选门禁。`pattern` 过滤器会展开 `{config.*}`，支持 glob 字符类/范围（`[ab]`、`[0-9]`、`[!a]`）以及类似 `glob::glob` 的字面 `]`/`-` 边界情况，`**` 在文件系统遍历和 DAG/重叠匹配器中均递归：`**` 路径组件匹配任意深度（包括零），因此结尾的 `/**` 既匹配直接文件也匹配嵌套文件，但仍要求至少一个组件（不匹配前缀目录本身）；以 `/` 结尾的模式匹配目录条目（`**/`、`sub/**/`、`**/sub/`、`**/*.secret/`）。递归模式会像 `glob::glob` 一样规范化 `./`、重复的 `/` 和 `/./`，字面前缀（包括方括号转义的字面组件如 `qc[[]1]`）会将遍历剪枝到其自身子树；会解析为 `..` 的方括号转义拼写（`[.][.]`、`[.].`、`.[.]`）不遍历父目录（只有原始的 `..` 组件才会）。目录输入的路径拼写会为声明路径和字面生产者输出规范化 `.`/`./`、重复的 `/` 和 `/./`；相对根目录输入只匹配严格位于其下的相对输出，空展开输入（例如 `{config.extra}` 默认为 `""`）不贡献边或缺失源要求。递归遍历跟随符号链接目录时使用基于祖先链的规范路径循环防护——不同别名各自枚举，同时循环会终止；字面根通过循环别名解析到词法祖先的模式（例如 `b/loop/**/*.txt` 且 `b/loop -> ..`）会被完全排除而不是遍历。它会带警告（按路径去重，范围为进程生命周期；每个 CLI 命令都是独立进程）跳过不可读的子子树以使可读匹配保留；不可读的字面根不产生任何匹配（快照/收集会报告根读取错误），而非递归模式保留 `glob::glob` 的 stat 语义，因此 `*/` 可以匹配递归 `**/` 跳过的不可读子目录。非递归模式中匹配到的不可读子目录会在清单收集时被跳过，而可读匹配仍会被记录。未过滤目录输入遵循快照分支语义：真实目录必须可列举，指向目录且可 stat 的符号链接按单个条目接受，在普通文件上声明的 `FilePatterns::Dir` 会被一致视为缺失/被跳过；可列举但不可遍历的目录（例如模式 `400`）仍视为存在，会带警告跳过无法 stat 的子项，并可能记录空清单或不完整清单（尽力而为的变更跟踪）。它还会跳过目标无法 stat 的条目（悬空符号链接）以及非 UTF-8 名称，使它们绝不会在就绪度、validate/W020、dry-run、可选门禁、run 或保留 shell glob 展开中被计为存在（未过滤的目录扫描也会忽略悬空符号链接）。格式错误的模式——未闭合字符类或空洞如 `[abc` 和 `a**b`，以及包含 `/` 的字符类如 `ref/[/]` 或 `ref/[a/b]`（`glob::glob` 在拆分路径组件时会拒绝它们）——不匹配任何内容，并且在 dry-run、validate、就绪度和执行器中一致不可解析。对未匹配目录模式的缺失源拒绝会指明该模式；未过滤的目录形状输入（无过滤器的已声明 `Dir`、位于普通文件上的 `Dir`，或普通尾斜杠/尾 `/.`/无扩展名路径）使用 `input directory '<path>' does not exist` 措辞，而不是称其为缺失文件。包含 glob 元字符的固定目录路径（如 `qc[1]`）按字面匹配——包括没有 `pattern` 的 `FilePatterns::Dir` 形式（缺失此类目录属于缺失源，其内容记录在输入清单中）。如果真正跳过的可选规则使**必需**非可选下游规则被阻塞（直接或间接），计划**不可运行**：必需使用方列于 `blocked`，带 `code: "OPTIONAL_DEPENDENCY"` / `kind: "optional_dependency"`，且 dry-run 以非零退出，与本地 `run` 失败一致（issue #1624）。可选依赖和 `required = false` 依赖不会阻塞计划。（此门禁仅限本地：`run --profile` 集群驱动器不评估 `optional_inputs_missing`。见 [可选与必需规则](../reference/workflow-format.md#optional-and-required-rules)。）
- 远程存储 URI（`s3://…`、`gs://…` 等）在本地未知，进行可选分类时绝不算作缺失本地路径；对 `optional = "any"`，未知远程输入会否决跳过，因为它可能就是存在的输入。
- 必需规则不同：无规则生产且磁盘缺失的必需源输入使计划**不可运行**（非零退出，issue #1646）——与 `run` 在调度前报告的拒绝相同。见 [可运行性与拒绝一致性](#runnability-and-refusal-parity)。
- 不归属于特定样本的缺失文件（例如共享参考路径不含样本名）报告在 `missing_global` 下。它们**不**改变各样本的就绪/等待计数——样本可以报告就绪，而工作流级输入缺失。不过，必需的缺失源输入仍会使 `run` 的缺失源门禁失败。
- 相对路径基于工作流文件目录解析，提供时基于 `--workdir`——与规则运行起点相同——因此从其他目录调用 dry-run 报告仍准确。`--workdir` 不同于工作流目录时，运行的[工作目录来源链接](run.md#custom-working-directory)实际会在那里物化的工作流仓库输入计为存在，逐规则输入状态使用同一视图（不列出 DAG 生产的中间文件）。ancient、`expand_inputs_baked`、远程、分块、清理、`[[references]]` 输出、目录目标、含 `..` 的仓库相对目标（不链接——使用规范化路径，例如 `sub/../data/S1.fq` 保持未链接）、工作目录父链不可用（目标父链中某层非目录或悬空符号链接），以及位于工作流仓库内的工作目录均不计为已物化，因此就绪报告与逐规则状态对哪些外部输入存在保持一致（issue #1644）。以斜杠结尾的普通输入即使名称包含 glob 元字符（`qc[1]/S1/`）也是字面目录，因此就绪度直接检查 `workdir.join(input)`，而不是把它们当作缺失模式。工作流路径或 `--workdir` 的等价拼写（`./sub`、`sub/`、`sub/.` 或绝对路径）在 checkpoint 查找、输入清单键生成和输出检查之前会规范化为同一有效基础目录，因此它们产生完全相同的计划结果，而不会错误地报告输入已变更；`checkpoint_preview.path` 等显示字段和建议命令保留调用时的拼写（issue #1671、#1679）。符号链接后跟 `..` 时使用与 `run` 的有效 workdir 和 sidecar 相同的词法规范化，因此 `run --workdir link/../target` 与匹配的 `dry-run` 会到达相同的 checkpoint 和输出。
- `--samples ready` 仅预览就绪样本，但就绪度部分仍覆盖整个队列，以便查看被排除内容。
- **零**样本就绪时预览为空 no-op：命令以 0 退出，给出队列报告、空计划（JSON 中 `nothing_runnable: true`、`runnable: false`），且不给出执行命令建议，而不是在样本域清空后因通配符展开失败。`run --samples ready` 随后会带等待列表中止。

`--json` 下同一报告机器可读：

```json
"samples": {
  "total": 100, "ready": 87, "waiting_count": 13,
  "ready_names": ["NA12878", "…"],
  "waiting": [{"name": "NA12891", "missing": ["data/NA12891_R2.fastq.gz"]}],
  "missing_global": []
}
```

匹配的 `--samples ready` 执行模式见 [`run`](run.md#incremental-data-arrival-samples-ready)。

## 磁盘可行性预检 {#disk-feasibility-preflight}

工作流声明 `[engine] min_free_disk` 时，dry-run 打印与 `run` **相同**的磁盘预检，在 dry-run 的基础目录测量——`--workdir` 或工作流文件目录——消息注明测量路径。目录尚不存在时，dry-run 测量其最近的现存祖先（只读；dry-run 绝不创建工作目录），并在消息中说明。传入运行将使用的同一 `--workdir` 可预览确切卷：

- `workdir starts below [engine] min_free_disk: …`——运行将立即进入 Hold，且在无在途任务时于 Hold 宽限轮次后中止（`OXO_FLOW_DISK_HOLD_ROUNDS` × `OXO_FLOW_DISK_TICK_SECS`，默认约 2 分钟），除非空间释放。
- `[engine] min_free_disk … exceeds the total capacity of the workdir volume …`——该卷永远无法满足阈值，无论删除什么。

两者都仅为警告：dry-run 退出码不变，因为预览可能在不同主机或不同 `--workdir` 上运行，且运行期 Hold 会先回收中间产物再中止。响应阶梯见[工作流格式参考中的 `[engine]`](../reference/workflow-format.md#engine-runtime-disk-pressure-guard)。

## 可运行性与拒绝一致性 {#runnability-and-refusal-parity}

`dry-run` 会拒绝 `run` 在调度前拒绝的计划，而不是以 0 退出并建议执行（issue #1646）：

- **E011 shell 安全阻断**——将要执行的规则，其渲染 shell（或 `pre_exec`）被 `run` 在生成子进程前应用的同一、考虑工作目录的 `validate_shell_safety_in_workdir` 门禁拒绝。诊断和修复提示沿用执行器原文；递归删除目标位于工作目录内的命令仍然允许（且不标记为 blocked）。本地计划验证共享有效命令（脚本/解释器构建、scratch/工作流根锚定、shell 前导、敏感路由）；集群路由的 `--profile` 计划则以集群作业脚本使用的嵌入后前导/后路由形式验证 `pre_exec`。该集群检查是计算节点形式的近似：它不渲染完整调度器作业脚本（例如带标记文件的受保护 pre_exec 失败子 shell，或环境包装器），这些脚本在作业提交时构建。
- **命令准备与通配符验证**——有效命令无法构建（`COMMAND_PREP`），或通配符/实例绑定违反执行器字符集、替换下限或渲染命令实例检查（`WILDCARD_INJECTION`）的规则，会以与 `run` 在生成子进程前相同的错误被拒绝。被拒绝的规则 `interpreter` 和 `[workflow.interpreter_map]` 值在渲染任何计划前导致工作流加载失败；`COMMAND_PREP` 是进入命令准备阶段的构建失败的计划期兜底。
- **缺失必需源输入**——DAG 中无生产者且磁盘缺失的必需输入，使用 `run` 原文 `workflow is missing N required source input(s) — no rule produces …` 及逐规则行报告。
- **集群路由 `--profile` 上的仅集群指令**（issue #1659）——`--profile` 路由到集群（`[cluster]` 生效）时，将执行的规则（`scratch = true`、`localrule = true`、`checkpoint = true`）会被拒绝，消息与 `run --profile` 和 `cluster submit`（包括 `cluster submit --dry-run`）相同且可操作，按序列出每个违规者——包括展开/默认的 `sample_pattern` 实例、重入重放实例，以及生产者将执行的延迟 `output_pattern` 使用方模板（按模板名报告，因为其实例仅在生产者运行后已知）。持久化 `checkpoint.output_pattern_domains` 从失效后检查点只读重放（已应用配置/输入失效——与 `run --profile` 重放快照相同），因此重放使用方实例出现在计划中；即使生产者是已完成跳过，非跳过重放使用方也按 `run --profile` 相同方式门禁。生产者现已失效的陈旧域不重放。执行集外的 `when`-false 及其他跳过规则不算违规者。本地计划和非集群配置继续遵循这些指令。
- **集群放置策略验证**（issue #1663）——当集群路由的 `--profile` 带 `[cluster.placement]` 时，该表使用与 `run --profile` 和 `cluster submit` 相同的规则验证：未知/无效值（空或重复分区、分区中含空白或逗号、未知 strategy/fallback/match 维度、空 match、不匹配的 probe、非正或超过 300s 的 probe_timeout）以及非 HPC/云后端上的 placement 均以 `code: "CLUSTER_PLACEMENT"`、`kind: "cluster_plan_gate"`、`directive: "[cluster.placement]"`、`rules: []` 和共享可操作 `message` 阻断计划。工作流中的未知 placement 键会更早被键白名单拒绝（`E017`）。

被阻断时，计划仍会渲染，以便看到有问题的规则和命令；但 `dry-run` 会在打印其人类可读或 `--json` 计划文档**之后**以非零状态退出，且不打印 `To execute: oxo-flow run …` 建议（改为显示显式 `plan is not runnable` 行）。输入缺失的可选规则本身不是阻断项；它们归类为 `SkippedOptional` / `skip-optional-inputs`（JSON 中为 `optional_skipped`），其余计划仍可运行。例外是真正跳过的可选规则阻塞**必需**非可选下游规则（直接或间接）：`run` 会按 #1624 契约使该规则失败，因此计划添加 `OPTIONAL_DEPENDENCY` 阻断项并不可运行。自身 `when` 条件在计划期判定为 false 的下游规则对本地执行器不是阻断项：`when` 主导阻塞依赖分类（此处和本地 `run` 中均如此），因此该规则报告为 `skip / when condition false`（`skip-when-condition`），即使可选上游被跳过或中间规则被阻塞，计划仍可运行。在计划期延迟的运行时读取器条件（对缺失或 pending 文件调用 `reads_count`/`wc_lines`/`file_size`/`regex_extract`/`json_value`）不会判定为 false，仍受阻塞分类约束；`run --profile` 会从提交中剪除计划期门禁关闭的规则，而不是将其计为跳过。

`--json` 增加以下顶层字段：

```json
"runnable": false,
"blocked": [
  {
    "code": "E011",
    "kind": "shell_safety",
    "rule": "evil",
    "source": "shell",
    "description": "dangerous recursive deletion of root/home",
    "message": "validation error: Shell command blocked: dangerous recursive deletion pattern detected in 'rm -rf /'",
    "suggestion": "Recursive deletions must target paths inside the run workdir; remove dangerous shell constructs or use a script file instead"
  },
  {
    "code": "MISSING_SOURCE",
    "kind": "missing_source",
    "rule": "consume",
    "input": "data/raw.txt",
    "message": "rule 'consume': input 'data/raw.txt' does not exist and no rule produces it"
  },
  {
    "code": "OPTIONAL_DEPENDENCY",
    "kind": "optional_dependency",
    "rule": "consumer",
    "dependency": "opt",
    "optional_upstream": "opt",
    "missing": ["data/absent.txt"],
    "message": "required rule 'consumer' depends on skipped optional rule 'opt' (missing: data/absent.txt) — run would fail with the rule blocked by the skipped upstream dependency",
    "suggestion": "provide the optional rule's missing input(s), add fallback input to an optional = \"any\" rule, make the dependent optional or required = false, or gate it with a when condition"
  },
  {
    "code": "CLUSTER_SCRATCH",
    "kind": "cluster_plan_gate",
    "directive": "scratch = true",
    "rule": "sort_bam",
    "rules": ["sort_bam"],
    "message": "`scratch = true` cannot be honored on the cluster path — 1 rule would run directly in the shared workdir, where fixed-filename outputs collide across concurrent instances; remove `scratch = true` or run the workflow on the local path (`oxo-flow run`) instead:\n  sort_bam"
  }
],
"optional_skipped": [{"rule": "optional_step", "missing": ["data/absent.txt"]}]
```

只有 `blocked` 为空、现有 `metadata` 契约无错误发现且 `env_manifest_issues` 为空时，`runnable` 才为 `true`（这些既有门禁也在文档输出后以非零退出）。`blocked` 条目：shell 安全阻断为 `code: "E011"` / `kind: "shell_safety"`；规则命令无法准备为 `code: "COMMAND_PREP"` / `kind: "command_preparation"`（run 在生成子进程前使规则失败）；通配符值/实例绑定被拒绝为 `code: "WILDCARD_INJECTION"` / `kind: "wildcard_validation"`；必需源缺失为 `code: "MISSING_SOURCE"` / `kind: "missing_source"`；`code: "OPTIONAL_DEPENDENCY"` / `kind: "optional_dependency"` 用于被真正跳过的可选上游阻塞的必需非可选规则（字段 `rule`、`dependency`——直接跳过的上游依赖——`optional_upstream`——根层跳过的可选生产者——`missing`，以及共享 `message` / `suggestion`）；集群计划门禁（`kind: "cluster_plan_gate"`）为规则指令 `code: "CLUSTER_CHECKPOINT_REENTRY"` / `"CLUSTER_LOCALRULE"` / `"CLUSTER_SCRATCH"`（带 `directive`、`rules` 排序违规者；恰好一条规则声明时也有 `rule`）或集群级 `[cluster.placement]` 验证 `"CLUSTER_PLACEMENT"`（`directive: "[cluster.placement]"`、`rules: []`），并带共享可操作 `message`；可执行计划的 `blocked` 为空。`optional_skipped` 与 `validate --json` 共享；两者判断相同有效配置和工作目录时结果相同（`validate` 始终相对于工作流文件目录解析；`dry-run --workdir`、`--profile`、`--samples` 和配置覆盖可改变其基础/有效配置）。

## 严格输出验证预览 {#strict-output-verification-preview}

`dry-run --verify-outputs` 预览 `run --verify-outputs` 和 `resume` 默认清单验证（issue #1426/#1646）。它使用与 `run` 相同的共享验证器，对检查点中已完成规则**只读**验证记录输出清单（不写检查点、不改文件），并基于 `run` 判定所用的同一失效后检查点状态（已应用中断、配置和输入失效阶段；配置失效或中断的规则报告该原因，而不是严格失败）。`failures` 证据和 `invalidated` 重跑集覆盖预览执行集中已完成规则：失败规则及其已完成下游显示为 `run` / `rerun`；从未完成的使用方和目标外规则不会报告为失效重跑（`run` 仍可能清除目标子集外已完成依赖记录的检查点信用）。`--rerun` 与 `run` 一样绕过验证。`resume --trust-mtime` 在恢复时恢复大小+mtime 判定；`dry-run` 没有 `--trust-mtime` 标志，按原样预览严格检查。仅当提供标志时，JSON 文档才增加增量 `output_verification` 对象：

```json
"output_verification": {
  "enabled": true,
  "failures": [
    {"rule": "producer", "path": "a.txt",
     "reason": "output 'a.txt' content hash does not match the manifest"}
  ],
  "invalidated": ["consumer", "producer"]
}
```

可执行预览退出 0；`--json` 每次调用仍为一个文档。

## 检查点感知重跑预览 {#checkpoint-aware-rerun-preview}

dry-run **只读**加载 `.oxo-flow/checkpoint.json`，并按 `run` 的方式对执行集中每条规则分类——使用相同的配置影响指纹、相同的输入清单和相同的 DAG 下游闭包——因此预览与实际 `run` 行为一致。无检查点时，仍对空状态进行相同分类（每条规则均“从未完成”，仍遵循 `when` 条件）。警告会明确检查点缺失，而不暗示已完成运行的状态：

```console
⚠ no checkpoint at ./.oxo-flow/checkpoint.json — treating every rule as never completed
```

```console
$ oxo-flow dry-run pipeline.oxoflow --samples NA12891
Plan: would run: 12 | skip: 0 | completed: 705 (DAG size: 717)
Checkpoint: ./.oxo-flow/checkpoint.json (modified 2026-08-10 14:32)
  completed: 705 | will run: 12 | will skip: 0 | protected (outside this run): 693
  rerun cascade: trim_cohort_NA12891 → align_cohort_NA12891 → combine_gvcfs → genotype_gvcfs → vqsr_snps
  1. trim_cohort_NA12891  [run: input changed]
  2. align_cohort_NA12891  [rerun: downstream of trim_cohort_NA12891]
  ...
  12. vqsr_snps  [rerun: downstream of trim_cohort_NA12891]
```

其余 99 个样本的 693 条已完成规则位于执行集之外——这些工作保持不变，计为 `protected`。

逐规则状态标记：

| 标记 | 含义 |
|---|---|
| `[run: never completed]` | 无检查点条目——将执行 |
| `[run: input changed]` | 输入文件与完成时记录的清单不同 |
| `[run: config changed]` | 完成以来配置值或规则定义变化；下一行注明变化的字段，例如 `     changed: shell`、`     changed: params, shell` 或 `     changed: environment: images/a.sif → images/b.sif`（issue #1719） |
| `[run: outputs missing]` | 声明输出不再存在 |
| `[rerun: downstream of X]` | 曾已完成，但位于将执行规则的下游（级联） |
| `[rerun: upstream of X]` | 已完成生产者先重新生成，因为规则 X 需要其（已墓碑或缺失）输出——惰性级联向上 |
| `[skip: up to date]` | 命中检查点——工作保持受保护 |
| `[skip: when condition false]` | 规则 `when` 条件对合并配置求值为 false——无论失效状态如何，`run` 都跳过 |
| `[skip: optional inputs missing]` | 输入缺失的可选规则——本地执行跳过（集群路由 `--profile` 计划不应用此门禁） |
| `[run: interrupted mid-run — outputs may be partial]` | 上次执行中途死亡；输出不可信，重新运行 |
| `[run: strict output verification failed: …]` | `--verify-outputs` 发现已完成规则的记录输出清单缺失/变化/无哈希——它及其已完成下游重跑 |

设置 `[engine] content_aware_cutoff = true` 后，仅因上游规则才会运行的规则会多出一行 `may be skipped if the output of X stays the same`。它仍计入 `would run`：输出是否不变，只有在 X 运行之后才知道。该标注遵循运行时截断的数据流规则：上游执行的每个输出都必须馈入下游规则的一个输入，因此仅通过 `depends_on` 关联上游的规则绝不会被标注。使用 `--json` 时，这些规则带有 `may_skip_if_unchanged`，即相应上游规则的列表。参见[内容感知截断](../reference/dag-engine.md#content-aware-cutoff)。

标题（`Plan: would run: N | skip: M | completed: K`）回答运行前最重要的问题：**接下来会发生什么**——多少规则执行、多少跳过、检查点保留多少已完成工作。DAG 总规则数显示为 `DAG size`，不放在标题数字位置——标题回答“接下来发生什么”；如果只显示裸规则总数，在多数规则已是最新时可能被误读为“全部重跑”。汇总行还回答保留了多少先前工作（`protected`）：执行集外规则保持不变。级联行展示影响链——一个样本的数据变化会传到队列级规则，这正是只看 DAG 无法看到的部分。

`--profile <NAME>` 应用与 `run` **相同**的合并（配置值填充工作流未设置的配置键），因此带配置的预览与带配置的 `run` 会失效内容一致；不带配置的预览则准确标出漂移。声明参考时，预览列出运行将重建的参考（"References: N reference build(s) would run"），使用与 `run` 相同的新鲜度辅助函数：输出缺失、来源新于输出，或定义/来源/配置指纹变化（读取存储的参考检查点，绝不写入）。传 `--skip-ref-build` 可假定已预构建，与运行标志一致。

临时规则（`temporary = true`）的建模与 `run` 完全一致：输出按设计删除的墓碑规则在无依赖需要时显示 `[skip: up to date]`，一旦依赖将再次执行就翻为 `[rerun: upstream of X]`——重新生成中间产物是预测计划的一部分，因此预览与实际运行保持一致。执行侧语义见 [`run`](run.md#temporary-rules-temporary-true)。

### 计划期 `when` 警告（`plan_warnings`，W047） {#plan-time-when-warnings-plan_warnings-w047}

逐实例 `when` 条件（`wildcard.<key>` / `{meta.<column>}`）在计划期判定。当实例因条件依赖尚不可用的运行时文件原子而被丢弃时——最常见的是生产者规则在运行中写入的标志 `file_exists('results/reference/.long_contig.flag')`——dry-run 打印 **W047** 警告，指明规则、`wildcard.*` 和 `{meta.*}` 上下文/值、作者条件、展开后的具体缺失路径，以及存在时声明匹配输出的规则：

```console
WARN [W047] when dropped wildcard-gated instance of rule 'gatk_long' at plan time
(wildcard.input_type="bam"): runtime file path(s) not yet available:
'results/reference/.long_contig.flag' (declared output of rule(s):
resolve_long_contig_mode); condition: `wildcard.input_type == 'bam' &&
file_exists('results/reference/.long_contig.flag')`. …
```

该警告是增量信息，出现在 `--json` 顶层 `"plan_warnings"` 数组（空时省略）。实例仍不在计划中——规划前预创建普通正向缺失路径、安排输入使其存在，或将运行时文件原子替换为计划期值（`config.*`、`wildcard.*`、`{meta.*}`）。仅为正向极性、非 pending 的缺失目标提供预创建建议；`!file_exists(...)` 下的缺失目标已满足，故省略。运行时读取器路径会展开（`counts/S1.txt`，而非 `counts/{sample}.txt`），并与具体实例化输出匹配 `produced_by`，绝不匹配原始模板（因此仅有 `S1` 时，`out/summary.txt` 不会成为生产者 `out/{sample}.txt` 的 pending）。陈旧 pending 输出——包括 `!(wc_lines('counts.txt') > 100)` 等否定运行时读取器下——使用 pending 输出措辞警告（"pending output path(s) not yet regenerated"），且不提供预创建/`touch` 修复，因为生产者会重新生成它们。规则级 pending 检测同样使用具体输出。普通计划期剪枝（通配符不匹配、配置标志、已存在的 `file_exists` 目标，或名称匹配模板但未实例化）保持沉默。追踪 W047 行也可能由其他展开通配符的命令（`validate`、`lint`、`touch`、`dry-run --samples`）打印一次，每进程去重、每次展开最多 100 条不同警告。非通配符规则级 `when` 不在计划期过滤，也绝不发出 W047。运行时 `output_pattern` 使用方警告属于运行时阶段，出现在 `run --json`。见[条件规则](../how-to/conditional-rules.md)。

### 孤立的 `sample_pattern` 完成记录 {#orphaned-sample_pattern-completions}

每次预览都会从磁盘重新推导 [`sample_pattern`](../reference/workflow-format.md) 发现域。检查点记住完成记录所基于的域，因此当样本文件消失时，实例会离开计划，但检查点仍声称它已完成，输出也留在磁盘上。dry-run 在 stderr 报告每个此类孤立项；使用 `--json` 时，还会在增量顶层 `orphaned_completions` 数组中报告（仅非空时出现）：

```
Warning: 1 instance completed with sample_pattern 'data/{sample}.txt' whose sample file is no longer discovered — the checkpoint still claims it as complete, but it is not in the current plan; recorded outputs are left on disk (never deleted automatically):
  ⚠ count_auto-discovered_b — sample 'b' is gone from the discovery domain (recorded output: res/b.count)
  hint: restore the sample file to re-admit it (a changed input re-executes the rule); if the sample is retired, remove the stale output and completion record
```

```json
"orphaned_completions": [
  {
    "rule": "count_auto-discovered_b",
    "sample": "b",
    "pattern": "data/{sample}.txt",
    "outputs": ["res/b.count"]
  }
]
```

`outputs` 列出记录的声明输出；检查点没有该规则的输出清单时为空。不会删除任何内容——预览仍为只读。`--samples` 过滤不算消失：域在过滤前从磁盘扫描捕获，因此仅被本次预览排除的样本保持沉默。恢复样本文件会清除报告；内容变化则触发普通输入清单重新执行。`status` 中的相同报告见 [孤立完成记录](status.md#orphaned-completions)。

预览严格只读，绝不修改检查点；它独立于 `run --rerun`（后者强制执行）——预览只**预测**，不改变执行语义。`--json` 下的相同预测是机器可读的：

```json
"checkpoint_preview": {
  "path": ".oxo-flow/checkpoint.json",
  "modified": "2026-08-10 14:32:00",
  "completed_total": 705,
  "summary": {"will_run": 12, "will_skip": 0, "protected_outside": 693},
  "plan": [
    {"name": "trim_cohort_NA12891", "status": "run-input-changed", "cascaded_from": null},
    {"name": "combine_gvcfs", "status": "run-cascaded", "cascaded_from": "trim_cohort_NA12891"},
    {"name": "qc", "status": "run-config-changed", "cascaded_from": null, "detail": "environment: images/a.sif → images/b.sif"}
  ],
  "cascade_chains": [["trim_cohort_NA12891", "combine_gvcfs", "genotype_gvcfs", "vqsr_snps"]]
}
```

顶层字段：`"profile"`（提供时为 `--profile` 名称）、`"placement"`（issue #1663；除非计划是集群路由且带有效的 `[cluster.placement]`，否则为 `null`：对象包含 `policy`——有效 `partitions`、`strategy`、`match`、`probe`、`probe_timeout`、`respect_rule_partition`、`fallback`——和 `eligible_pool`，仅当传入 `--resolve-placement` 时另有 `resolved`（`[{rule, partition, node, source, strategy?, fallback_reason?}]`））和 `"reference_builds"`（运行将构建的参考名——输出缺失、来源较新，或定义/来源/配置指纹变化，使用与 `run` 相同新鲜度辅助函数评估；`--skip-ref-build` 清空列表；集群（`--profile`）运行共享此计划，并在提交作业前于提交主机物化构建——issue #1580）。`"orphaned_completions"` 仅在先前发现的样本从 `sample_pattern` 域消失时出现（见 [孤立的 `sample_pattern` 完成记录](#orphaned-sample_pattern-completions)）。`"output_symlink_warnings"` 为增量字段，仅当预览基础下已存在的具体声明输出为绝对/`..` 符号链接时出现（[W046](../reference/glossary.md#diagnostic-codes)，与 `validate` 相同的已有输出检查；新运行在运行时创建的符号链接在预览时无法判定）——`{"code", "rule", "message", "suggestion"}` 对象数组，stderr 上有对应 `Output symlink warnings:` 块。Dry-run 检查计划展开后的具体实例（展开成功时）：跳过未解析通配符/`output_pattern` 模板和 `scratch = true` 规则，绝不检查绝对/`..` 声明输出路径。对此类路径，dry-run 既不发出 E009 也不发出 W017（它们属于格式诊断：`lint` 对绝对输出报告 W017、对 `..` 输出报告 E009；`validate` 对 `..` 报告 E009，但不呈现 W017）。悬空符号链接以悬空目标措辞警告（本地验证按缺失失败，而非通过）。见[符号链接输出策略](../how-to/run-on-cluster.md#symlink-outputs-policy)。

待执行规则声明的环境规范文件完全按 `run` 启动时方式预检：每条非跳过规则的本地 `conda`/`mamba` YAML 和 `pixi = "…"` 清单规范基于工作流目录解析，并检查存在性/依赖，但仅当候选在本主机参与选择竞争时（issue #1649）——即作者/操作者偏好顺序下首个主机可用候选，或全部不可用时每个合格候选。未使用回退的缺失或无效规范不报告。问题出现在顶层 `"env_manifest_issues"`（`{"rule", "spec", "backend", "message"}` 对象数组，`spec` 已解析），人类 stderr 增加对应块；与循环或解析错误一样，非空列表使命令在 JSON 文档打印**后**以非零退出，因此机器使用方从 stdout 读 JSON，从 stderr 或退出码读失败原因：

```json
"env_manifest_issues": [
  {"rule": "trim_cohort_NA12891", "spec": "envs/trim/pixi.toml",
   "backend": "pixi", "message": "pixi manifest 'envs/trim/pixi.toml' not found — …"}
]
```

状态值：`run-never-completed`、`run-input-changed`、`run-config-changed`、`run-outputs-missing`、`run-cascaded`、`run-cascaded-upstream`、`run-forced`、`run-interrupted`、`run-output-verification-failed`、`skip`、`skip-fresh`、`skip-when-condition`、`skip-optional-inputs`、`skip-blocked-optional-dependency`。元数据契约出现在顶层 `"metadata"`（与 `validate --json` 相同的稳定、排序发现数组——见[元数据契约参考](../reference/workflow-format.md#metadata-contract-workflowmetadata_schema)）和 `"metadata_digest"`（契约加有效行的规范 `sha256:<hex>` 摘要，或 `null`）。错误发现使预览在 JSON 文档打印**后**非零退出；警告保持退出 0。

0. 声明 `[workflow.metadata_schema]` 是严格性开关——无模式的元数据表只产生警告。该部分在 `--samples` 过滤前对作者原样工作流评估。

`--json` 还在顶层发出**执行计划界面**（`schema_version: 1`）——人类 stderr 计划的结构化镜像，供 CI 脚本和工具使用，无需 grep 彩色文本：

```json
"plan": [
  {"name": "trim_cohort_NA12891", "status": "run", "reason": "input changed",
   "cascaded_from": null, "threads": 4, "memory": "16G",
   "environment": "conda", "command": "trimmomatic PE …",
   "inputs": […], "outputs": […],
   "inputs_expanded": […], "outputs_expanded": […]}
],
"summary": {"would_execute": 12, "will_skip": 0, "total_rules": 12},
"suggested_jobs": 2,
"sample_groups": [{"name": "cohort", "samples": […]}],
"pairs": [{"pair_id": "…", "experiment": "…", "control": "…"}],
"missing_inputs": ["inputs/A.txt", "inputs/B.txt"],
"runnable": false,
"blocked": [{"code": "MISSING_SOURCE", "kind": "missing_source",
  "rule": "trim", "input": "inputs/A.txt",
  "message": "rule 'trim': input 'inputs/A.txt' does not exist and no rule produces it"}],
"optional_skipped": [{"rule": "optional_qc", "missing": ["inputs/extra.txt"]}]
```

`status` ∈ `run | skip | rerun` 与 stderr 方括号前缀匹配；`reason` 携带状态文本。输入缺失的可选规则使用 `skip`，原因为 `optional inputs missing`（机器标签 `skip-optional-inputs`）；被跳过可选链阻塞的非可选规则使用 `skip`，原因为 `blocked by skipped optional upstream '<root>'`（机器标签 `skip-blocked-optional-dependency`）；严格验证失败使用 `run`，原因为 `strict output verification failed: …`（机器标签 `run-output-verification-failed`）。`environment` 指明解析器在本主机为规则有效环境选择的后端——遵循作者 `prefer` 顺序、操作者偏好（`OXO_FLOW_ENV_PREFER` > `[cluster] environment_prefer`）和主机能力（issue #1605）——绝不采用旧式首个声明字段。规范允许多个候选时，计划条目（及对应 `rules` 数组条目）还携带 `environment_candidates`，给出完整优先顺序；人类列表渲染为 `env=<selected> (candidates: …)`。预览主机上无可用候选时，条目还携带 `"environment_unavailable": true`（人类行显示 `unavailable on this host`）——预览仍可渲染供离线检查，而 `run` 是失败关闭门禁。操作者偏好排除所有声明后端时，在任何列表前计划门禁即失败（E026）。因规则定义变化而失效的规则（状态 `run-config-changed`，原因 `config changed`）还携带 `detail`——与人类 `changed:` 行相同的字段变化文本（`"shell"`、`"params, shell"`、`"environment: images/a.sif → images/b.sif"`；issue #1719）。该字段为增量字段，仅当检查点记录了逐字段指纹且变化可归因时出现；较旧检查点保持裸状态。否则 `--json` 不改变人类 stderr 输出。`inputs`/`outputs` 保留声明的原始模式；`inputs_expanded`/`outputs_expanded` 是引擎将触碰的精确逐实例路径——已解析 `{config.x}` 值**和**实例自身扇出绑定（`[[sample_groups]]`/`[[pairs]]` 元数据列、`[[values]]`、scatter），与执行器启动规则使用同一作用域，因此也与人类列表展示的展开相同。`command` 是从同一逐实例作用域渲染的 shell 或 script 命令：对 `script =` 规则，它是展开并按解释器解析后的 script 命令（已应用解释器覆盖与 `[workflow.interpreter_map]`，与执行器构建的命令相同）；同时声明两者的规则会先显示 shell 命令再显示 script 命令；仅当规则既未声明 `shell` 也未声明 `script` 时，`command` 才为 `null`。工作目录相对路径保持作者所写形式（预览没有运行工作目录；运行时执行器将相对 script 路径锚定到工作目录）。`missing_inputs` 是 `input ✗` 行和 `Sample readiness:` 部分背后的扁平去重列表——与 `validate --json` 在相同有效配置和工作目录下的字段及语义相同，因此 CI 门禁无需解析人类文本即可看到静态不可生产输入。可选规则的缺失输入单独归入 `optional_skipped`（相同有效配置/工作目录下形状和内容与 `validate --json` 相同；作为更早计划规则声明输出且该规则将运行或保留输出的输入视为可满足，不列出，issue #1667），绝不出现在 `missing_inputs`；`runnable` 和 `blocked` 镜像[可运行性与拒绝一致性](#runnability-and-refusal-parity)所述门禁。上游规则生产的目录输入，只要该目录下任一上游声明输出满足即可（与 DAG 所用目录匹配相同；除非上游也声明该共享路径，否则排除使用方自身回写输出），因此新工作目录上它们不出现在 `missing_inputs`。

### `--json` 错误契约 {#-json-error-contract}

使用 `--json` 时，只要参数解析成功，stdout 始终恰好为**一个** JSON 文档，无论成功或失败。**例外：** clap 级解析错误（未知选项/子命令、缺少必需参数）以退出码 2 结束，stderr 给出 clap 诊断，stdout **无** JSON 文档——没有已解析命令可报告。无 `prefer` 的歧义多后端环境（E026）或格式错误的 `prefer` 列表会更早作为计划期门禁失败（与 `validate` 相同检查），不构建计划。dry-run 在计划构建前失败（工作流不可读、TOML 解析错误、无效 `--arg` 覆盖等）时，该文档为共享失败信封，命令退出 1：

```json
{
  "command": "dry-run",
  "errors": [{"code": "PARSE", "message": "…"}],
  "workflow": "broken.oxoflow"
}
```

工作流文件不存在时使用 `code` = `NOT_FOUND`（拼错的路径绝不会被误标为语法问题），工作流解析/反序列化失败使用 `PARSE`（与 `validate --json` 和 `lint --json` 相同），其他计划前失败使用 `ERROR`，包括未知尾部 `--flag`（覆盖解析器错误包装进信封）。`--json` 放在尾部覆盖 token 之后仍会被识别为全局标志以输出信封；错放标志本身会带指引报告。计划文档打印**后**检测到的失败（E011 shell 安全阻断、缺失必需源输入、集群路由 `--profile` 上的仅集群指令、元数据契约错误，或声明的 pixi 清单不存在）保持单文档契约：计划仅打印一次，带 `runnable: false`（前三项带 `blocked` 发现），命令非零退出——不输出第二份文档。`To execute:` 运行命令仅为可执行计划打印，并从当前调用推导（issue #1659）：携带实际 `--profile <name>`、显式 `-d <workdir>`、选择标志（`-t`、`--module`、`--samples`）、已应用运行上下文（`--rerun`、`--resume-failed`、`--verify-outputs`、`--skip-ref-build`、`--cache-dir`）和非敏感配置覆盖。`--arg KEY=VALUE` 条目作为标志输出在尾部位置覆盖（`KEY=VALUE` / `--KEY=VALUE` / `--KEY VALUE`）之前，保持位置参数后 `--arg` 的优先级（重复键保留 `--arg` 值）。敏感覆盖（`[config] key = { sensitive = true }`）从建议省略，避免其值回显到终端。集群路由配置建议 `oxo-flow run <workflow> --profile <name>`，不含仅本地的 `-j`；本地计划保留 `-j <n>`。集群路由且带 `[cluster.placement]` 的配置还会打印有效策略和合格池（人类可读 `Placement:` 块；JSON `placement.policy` / `eligible_pool`），而不探测调度器。传入 `--resolve-placement` 会执行一次显式只读探测，并在 `Placement: resolved (read-only probe, nothing submitted)` / JSON `placement.resolved[]` 下添加每条规则预期选择的**近似预览**。该预览按数组签名（模板、指令、依赖集）静态分批，上限为 `min(max_array_size, max_submitted)`，并在一次性状态中核算每个静态块的元素预留；它不模拟每轮配额、运行时 `when` 门禁、结算时机或跨规则在途竞争，因此实际运行可能以不同方式拆分块。该标志要求集群路由配置带 `[cluster.placement]`，且绝不提交作业。

计划前失败包括共享计划期门禁，因此 dry-run 与 `run` 以相同措辞拒绝相同工作流：未定义的 `{config.<key>}`（[E005](../reference/glossary.md#diagnostic-codes)，绝不放宽），无效的 `when` 条件（E018 裸标识符、W030 格式错误的 `regex_extract(...)`、W048 格式错误的 `json_value(...)`；标题 `workflow has invalid when conditions — fix before running: …`），以及规则未声明任何来源的引擎保留占位符——无 `log =` 的 `{log}`/`{log[0]}`、无内存的 `{memory}`、transform combine shell 外的 `{chunks}`、N > 0 的 `{log[N]}`，或无 `[[values]]` 表或规则扇出绑定可提供的 `{values.<name>}` 引用——`envvars` 值、字符串参数值和 `benchmark` 路径绝不接受命名空间展开，因此即使表或绑定提供名称，该 token 在这些位置仍被拒绝（E024）。E024 遵循迁移逃生口：设置 `[engine] strict_placeholders = false`（或 `OXO_FLOW_STRICT_PLACEHOLDERS=0`）时 dry-run 打印警告并照旧规划——但输出路径中的裸 `{log}`/`{memory}`/`{chunks}`/`{threads}`/`{effective_threads}`/`{effective_memory_mb}`/`{input}`/`{output}` 被无条件输出路径门禁拒绝，因此计划门禁仍失败关闭。

## 示例 {#examples}

### 自动发现预览 {#preview-with-auto-discovery}

```bash
# Auto-discover workflow in current directory
oxo-flow dry-run
```

### 预览指定工作流 {#preview-a-specific-workflow}

```bash
oxo-flow dry-run pipeline.oxoflow
```

### 预览指定目标规则及依赖 {#preview-a-specific-target-rule-and-its-dependencies}

```bash
oxo-flow dry-run pipeline.oxoflow -t align
```

### 预览多个目标规则 {#preview-multiple-target-rules}

```bash
oxo-flow dry-run pipeline.oxoflow -t align -t sort_bam
```

### 详细输出 {#with-verbose-output}

```bash
oxo-flow dry-run pipeline.oxoflow -v
```

---

### 预览中的检查点重入 {#checkpoint-re-entry-in-previews}

检查点规则仍最新的记录重入会重放到预览：预览展示真实运行将执行的同一静态计划（第 1 轮实例显示为最新跳过）。可能在运行时添加实例的检查点规则列在 `--json` 的 `reentry` 部分（`recorded` + `possible`）。见[工作流格式](../reference/workflow-format.md#checkpoint-re-entry)。

## 输出 {#output}

```
⚠ no checkpoint at ./.oxo-flow/checkpoint.json — treating every rule as never completed
Checkpoint: ./.oxo-flow/checkpoint.json (modified unknown time)
Plan: would run: 3 | skip: 0 | completed: 0 (DAG size: 3)
  1. generate_data  [run: never completed]
     threads=1
     outputs: ["data/raw.csv"]
     command: mkdir -p data
echo 'id,name,value' > data/raw.csv
for i in $(seq 1 100); do echo "$i,item_$i,$((i * 37 % 1000))"; done >> data/raw.csv

  2. transform  [run: never completed]
     threads=1
     outputs: ["data/filtered.csv"]
     command: head -1 data/raw.csv > data/filtered.csv
awk -F',' 'NR>1 && $3 > 500' data/raw.csv >> data/filtered.csv

     input ✗: data/raw.csv
  3. summarize  [run: never completed]
     threads=1
     outputs: ["results/summary.txt"]
     command: mkdir -p results
total=$(tail -n +2 data/filtered.csv | wc -l)
echo 'Welcome to oxo-flow' > results/summary.txt
echo "Filtered records: $total" >> results/summary.txt
echo "Generated by oxo-flow file-pipeline" >> results/summary.txt

     input ✗: data/filtered.csv

Summary: 3 rules, total 3 threads declared, max 1 threads/rule

To execute:  oxo-flow run 02_file_pipeline.oxoflow -j 1
```

人类可读计划输出到 **stderr**（包括 `Summary:` 和 `To execute:` 行），以便在重定向作业输出之上仍然可见；使用 `--json` 时，机器可读报告改为输出到 **stdout**。上述示例是全新状态的首次运行：`⚠ no checkpoint …` 警告和 `Checkpoint:` 行位于计划前，每条规则带 `[run: never completed]` 标记（见下文）。已有检查点时，警告替换为检查点状态详情，已完成规则显示 `[skipped]`/重入标记。样本作用域输出还包含 `Sample readiness:` 部分。检查点文件存在但**损坏**时，警告指明损坏而非声称缺失——计划随后降级为空状态，使 dry-run 仍可作为恢复工具；在该文件被修复或移除前，`oxo-flow run` 拒绝启动。

---

## 注意事项 {#notes}

- 工作流文件可选；未指定时自动发现先找 `main.oxoflow`，再按字母序找任意 `*.oxoflow`
- 未找到 `.oxoflow` 文件时，错误信息建议运行 `oxo-flow init` 创建
- 不执行 shell 命令——dry-run 为只读
- 检查点也**只读**加载——dry-run 绝不保存、不建立基线、不使磁盘内容失效
- 预览镜像 `run` 增量语义；独立于 `run --rerun`（强制执行）和 `run` 配置变更失效——见 [Run](run.md)
- 完整显示 shell 和 script 命令——可能跨多行；`script =` 规则的命令显示占位符展开、解释器解析后的结果，工作目录相对路径保持作者所写形式
- 每条规则显示环境类型（conda、docker 等）
- 逐规则显示线程和资源设置
- 在投入计算资源前用 dry-run 验证工作流
- 指定 `--target` 时，仅显示指定规则（或指定输出产物的唯一生产者）及其全部传递依赖——排除下游规则

!!! info "中文翻译说明"
    本页由 coding agent 直接依据英文原文逐页翻译；命令、代码、路径和诊断标识符保持不变。如语义存在疑问，请以英文原文为准；欢迎提交术语或译文修正。

    [阅读英文原文](https://oxo-flow-docs.invalid/latest/commands/dry-run/)
