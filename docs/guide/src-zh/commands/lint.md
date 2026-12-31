# `oxo-flow lint` {#oxo-flow-lint}

!!! info "中文翻译说明"
    本页由 coding agent 直接依据英文原文逐页翻译；命令、代码、路径和诊断标识符保持不变。如语义存在疑问，请以英文原文为准；欢迎提交术语或译文修正。

    [阅读英文原文](https://oxo-flow-docs.invalid/latest/commands/lint/)

对 `.oxoflow` 文件运行最佳实践 lint 检查。

---

## 用法 {#usage}

```
oxo-flow lint [OPTIONS] <WORKFLOW>
```

---

## 参数 {#arguments}

| 参数 | 说明 |
|---|---|
| `<WORKFLOW>` | `.oxoflow` 工作流文件路径 |

---

## 选项 {#options}

| 选项 | 短选项 | 默认值 | 说明 |
|---|---|---|---|
| `--strict` | — | — | 将警告视为错误（非零退出） |
| `--ai` | — | — | 启用 AI 语义 lint |
| `--verbose` | `-v` | — | 启用详细（调试级）日志 |
| `--quiet` | — | — | 抑制信息输出——省略版本横幅；lint 诊断和摘要仍打印（已验证：使用 `--quiet` 输出逐字节相同） |
| `--no-color` | — | — | 禁用彩色输出 |
| `--json` | — | — | 向 stdout 输出机器可读 JSON；`--json` 下不向 stderr 写入任何人类可读输出（与 `validate --json` 约定相同） |

---

## 示例 {#examples}

### 运行标准 lint {#run-standard-linting}

```bash
oxo-flow lint pipeline.oxoflow
```

### 运行严格 lint {#run-strict-linting}

```bash
oxo-flow lint pipeline.oxoflow --strict
```

---

## 输出 {#output}

```
oxo-flow v0.39.0 — Rust-native bioinformatics pipeline engine
  warning [W003]: rule has no description (rule: bwa_align)
    hint: add description = "Brief one-line description of what bwa_align does" to this rule
  info [W004]: rule has a shell command but no log file specified (rule: bwa_align)
    hint: add log = "logs/bwa_align.log"
  info [W007]: leaf rule (no dependents) could be marked as target = true (rule: fastqc)
    hint: add target = true to this rule
  info [W025]: rule uses deprecated rule-level threads/memory (rule: bwa_align)
    hint: replace `threads = N` / `memory = "8G"` with `resources.threads = N` / `resources.memory = "8G"` under this rule

Summary: 0 errors, 1 warning, 3 info
```

每条诊断在有建议时打印 `hint:` 行，风格与 `validate` 和 `run` 输出一致。

`Summary: N errors, M warnings, K info` 属于输出契约，在**每次**人类可读运行时打印——包括解析失败：lint 在错误块和退出 1 结果前打印 `Summary: 1 error, 0 warnings, 0 info`（解析错误计为一个错误）。因此抓取摘要的脚本在 lint 失败时也能依赖它。在 `--json` 下，同一失败作为单个 `diagnostics` 条目到达，`severity: "error"`，语法/反序列化错误的 `code` 为 `PARSE`，工作流文件不存在时为 `NOT_FOUND`（与 `validate --json` 和 `dry-run --json` 报告相同的代码）。

在 `--json` 下，命令只向 stdout 写入 JSON 文档，不向 stderr 写入任何人类可读输出——无横幅、无诊断块、无 `Summary:` 行、无 AI 叙述（与 `validate --json` 相同的 `--json` 约定；stderr 上只剩追踪层输出以及失败退出时的最终 `Error:` 行）。文档携带 `command`、`workflow`、`strict`、`diagnostics`（每个含 `severity`、`code`、`message`、`rule`、`suggestion`，存在时还有 `coercion_rule`）、`metadata`（元数据契约发现，见下文）、`error_count`、`warning_count`、`info_count` 与 `passed`（`error_count == 0 && (!strict || warning_count == 0)`）。解析失败时携带 `"metadata": []`，确保每个文档都含该键。

`lint` 与 `validate` 完全相同地评估[元数据契约](validate.md#metadata-contract-findings-meta-)（`META-001`–`META-012`）：发现位于 `--json` 输出的专用 `metadata` 数组（绝不重复进 `diagnostics`），错误发现计入 `error_count` 并以退出码 1 失败，警告计入 `warning_count`（及 `--strict`），人类可读输出在 `Summary:` 行前为每个发现打印一行。

`lint` 运行与 `validate` 相同的格式/DAG 验证流程，因此包含每个格式层 `validate` 错误，包括 [E024](../reference/glossary.md#diagnostic-codes)：引擎保留占位符在当前界面永远无法替换（无 `log =` 的 `{log}`/`{log[0]}`，N > 0 的 `{log[N]}`，无内存的 `{memory}`，transform combine shell 外的 `{chunks}`，以及无 `[[values]]` 表或规则扇出绑定可提供的 `{values.<name>}` 引用——这是无歧义命名空间形式，而裸 `{name}` 可能是合法 shell 花括号程序并保持字面）。声明表、样本对/组元数据列、`sample`/`group`、`input_groups` 键，或真实使用方上发现的 `output_pattern` 通配符，都会绑定 `{values.<name>}` 并抑制发现；scatter 变量不会（scatter 仅处理通配符——裸 `{scatter_variable}` 有效，`{values.<scatter_variable>}` 为 E024），`envvars` 值、字符串参数值和 `benchmark` 路径也不会——即使声明表或绑定组合名称，这些界面也绝不接受命名空间展开。完整界面列表见 [`validate`](validate.md)。

`W034`（越界 `{input[N]}`/`{output[N]}` 引用或规则未声明的命名键）和 `W024`（无声明来源通配符）为警告；措辞现区分界面：`output` 路径未绑定通配符由 `run` 在规则派生前拒绝，`input` 路径未绑定通配符保持字面，仅 shell token 按字面执行。通配符名匹配 `[config]` 键时，W024 提示可能拼写错误（`{outdir}` → `{config.outdir}`）。

W024 扫描 **shell** 界面，使用引擎 shell 感知花括号遍历（与执行期占位符门禁相同）：`${VAR}` 是 shell 参数展开而非引擎占位符，因此 `shell = "X=1; echo ${X} > {output}"` 不产生通配符警告。逐实例扇出展开和执行器渲染器应用相同规则并保持整个 `${...}` 组不变（`echo ${threads}` 原样到达 shell，绝不变成 `${4}`；即使 `{sample}` 扇出，`${q:-{sample}}` 仍保持字面）。路径界面——`input`、`output`、`log`、`benchmark` 和 `script`——由引擎渲染而非 shell 解析，因此保留普通通配符扫描；即使解释器引导的 `script` 声明也作为一个路径界面字段扫描，而非按 shell 解析。

[W007](../reference/glossary.md#diagnostic-codes) 建议 `target = true`：标记为 target 的规则在 `oxo-flow run` 无显式 `-t` 时默认构建，因此标记最终叶规则（如上 `fastqc`）使其进入默认运行——见[工作流格式：优先级与目标](../reference/workflow-format.md#priority-and-targeting)。[W025](../reference/glossary.md#diagnostic-codes) 标记已弃用的规则级 `threads = N` / `memory = "8G"` 字段（v0.4 起由 `[rules.resources]` 取代），使旧工作流显现迁移而非静默沿用旧设置——见[工作流格式：规则资源](../reference/workflow-format.md#resources-extended)。[W031](../reference/glossary.md#diagnostic-codes) 标记读取 `when` 门控生产者输出、却无自身 `when` 门禁的使用方：生产者门禁关闭时文件不出现，使用方输入在计划期无法解析（dry-run `input ✗`）或运行直接失败。通配符模板在规范化每个 `{...}` 占位符后匹配，完全字面路径按字面匹配——门控生产者的字面输入同样危险。修复为使用方加匹配 `when` 门禁，或拆成 `when` 门控变体（`multiqc`/`multiqc_pseudo` 惯例）。声明容忍缺失生产者的使用方不标记：`optional = true` / `"any"` 规则、`input_groups` 磁盘发现回退，以及已有任何 `when` 门禁的使用方。

[W033](../reference/glossary.md#diagnostic-codes) 标记两条规则写同一输出路径——包括同模板不同通配符名（`variants/{smp}.vcf` 对 `variants/{sample}.vcf`）和相同字面路径。引擎不会拒绝运行：两条规则均执行，后完成者会静默覆盖前者（实测运行报告成功，且两条冲突规则均执行），因此下游会消费错误的文件。修复方式是为每个写入者使用独立的输出目录；或在两条规则互斥替代时添加 `when` 门禁（`wgs_coverage`/`wes_coverage` 惯例）。多生产者输出仍是受支持的功能，因此这里为警告而非错误。`{config.*}` 占位符在比较模板前按解析配置展开，因此 `out_dir = "results"` 时，`{config.out_dir}/{sample}.vcf` 与字面 `results/{sample}.vcf` 冲突；值不同时不与 `{config.alt_dir}/{sample}.vcf` 冲突。

两个写入者均带有有意义的 `when` 门禁，且为同一表达式的**互补空字符串检查**——一侧 `X != ''`，另一侧 `X == ''`（配对/仅肿瘤 `mutect2_paired`/`mutect2_tumoronly` 形态）。此时每条规则恰好只在另一条规则不运行时运行，因此永不竞争，运行时冲突不可达。W033 随后降为 **info** 注记并点名共享表达式（“… their `when` gates are complementary on 'X' — collision is not reachable at runtime”），而不是警告。检测有意保持狭窄：仅单个顶层 `==`/`!=`，右侧为字面空字符串 `''` 或 `""`，左侧两侧为相同裸 `config.<name>` 或 `wildcard.<name>` 引用。这是检测器能以精确互补语义证明的唯一形态。复合条件（`&&`/`||`）、其他比较运算符（`==`/`!=` 除外）、函数调用或无资格标识符左侧、不同表达式、非空或未加引号右侧，以及任一写入者无门禁，均保持普通警告——语法互补不能证明运行时互补：共享析取项会使两个门禁都短路为真，而自 issue #1717 起无法解码的比较会判定为 false（失败关闭）而非回退默认真判决，因此只有精确的互补形态才会降级。参见[故障排除 → 输出冲突](../how-to/troubleshooting.md#output-collisions-silent-overwrite)。

[W034](../reference/glossary.md#diagnostic-codes) 标记越界 `{input[N]}` / `{output[N]}` 占位符，或规则未声明的 `{input.key}` / `{output.key}`。替换循环仅渲染 `0..len` 索引（列表形式：声明顺序；映射形式：键排序；目录形式：单条目），且仅渲染已声明命名键——其他内容在渲染后保持字面花括号文本，工具收到 `{input[5]}` 等路径并以无关“文件不存在”错误失败，掩盖真正错误。修复取决于输入形状：使用范围内索引（映射索引遵循排序键而非文本顺序），改用裸 `{input}` / `{output}` 插值全部条目，或——带角色 IO 的首选——声明映射并使用命名访问（`tumor = "..."` + `{input.tumor}`），也可抵御重排。渲染脚本中的注释行豁免，`script` 路径与内联 `shell` 同样检查。

[W032](../reference/glossary.md#diagnostic-codes) 标记 `[config]` 键**名**看似秘密（`token`、`secret`、`passwd`、`password`、`credential`、`api_key`、`access_key`、`private_key`、`ssh_key`、`key`——按词/段边界匹配，因此仅包含子串的 `tokenize`、`password_length_hint` 不标记）却未声明 `sensitive`：其值会以明文进入命令记录、stderr 尾部和检查点——在共享集群和 CI 产物中泄露凭据。修复即声明本身：

```toml
[config]
api_token = { default = "sk-...", sensitive = true }
```

声明敏感键经环境路由并在磁盘脱敏，因此 W032 绝不标记它们——见 [`[config]`——配置变量](../reference/workflow-format.md#config-configuration-variables)。

[W035](../reference/glossary.md#diagnostic-codes) 标记命令读取 shell glob（如 `cat stats/*.count.txt`）却没有输入声明的规则。glob 由 shell 在运行时展开，DAG 构建器看不到具体文件：规则不会与生产者建立边，可能在文件存在前调度，并以 `cat: 'stats/*.count.txt': No such file or directory` 失败。修复方式是在 `input = [...]` 中声明 glob——glob 输入由 DAG 构建器编译并连接到每个匹配的生产者输出，因此会创建真实边；或在汇集/扇入步骤中用 `expand_inputs` 列出文件。模式参数（`find data -name '*.tmp'`）和清理命令（`rm -rf build/*`）不是数据读取，不会标记。

[W036](../reference/glossary.md#diagnostic-codes) 标记声明 `input_function` 的规则。该字段会被解析并往返，但引擎不执行动态输入解析——函数绝不会被调用，因此规则输入列表保持声明原样。由于 `input_function` 还会抑制 W035 的 glob-only 启发式，未声明 glob 输入的规则看起来会静默安全；W036 会同时触发，使缺失的动态行为绝不不可见。修复方式是静态声明输入（`input = [...]`、glob 输入或 `expand_inputs`）。

[W037](../reference/glossary.md#diagnostic-codes) 标记 `resource_hint` 设置 `runtime` 或 `io_bound` 的规则。两字段会被解析和往返，但无使用方——内存估算器只读 `input_size` 和 `memory_scale`。修复为声明强制限制（`resources.time_limit`、`resources.memory`、`resources.threads`）；保留提示仍是合法 TOML，外部工具可继续写入。

[W039](../reference/glossary.md#diagnostic-codes) 标记带引擎不识别的点分 `{namespace.key}` 占位符——如本意 `{meta.batch}` 却写 `{metadata.batch}`。裸 `{token}` 通配符已有未知通配符警告，`{input.…}`/`{output.…}` 错误有各自 W034 检查，但不认识的*点分*命名空间曾穿过所有守卫：token 渲染为字面花括号文本，工具在看似有效输入上失败。拼写为前缀扩展或截断形式时，诊断建议最近识别命名空间（`metadata` → `meta`，`conf` → `config`）；awk `'{print $1}'` 等 shell 花括号文本和注释行不标记。

[W040](../reference/glossary.md#diagnostic-codes) 标记无可运行命令的规则：`shell` 缺失或空/仅空白，且无非空 `script`。这是 [E022](../reference/glossary.md#diagnostic-codes) 的 `lint` 镜像——引擎运行时跳过此规则（“no shell or script defined”），因此工作流验证通过却静默什么都不做。经典来源是 `oxo-flow import` Nextflow process 时未捕获 `script:` 块；升级后重新导入或手工补命令。`transform` 规则豁免，命令位于 `transform.map`/`transform.combine`。

[W041](../reference/glossary.md#diagnostic-codes) 标记无绑定来源却引用样本域——`{sample}`、`{group}`、`{wildcard.sample}`、`{wildcard.group}` 或 `{meta.<column>}`——的规则。规则会恰好运行一次且 token 未绑定（执行期占位符门禁拒绝渲染命令）。修复为在 `input`/`output` 绑定域并声明来源（`[[sample_groups]]`、`[[pairs]]`、`sample_pattern`、`pairs_pattern`、`[[values]]` 或 scatter）——或有意单实例读取 `{meta.*}` 时加 `singleton = true`。`singleton` 仅抑制 **lint** 诊断；执行期门禁仍拒绝渲染后残留的 `{meta.*}` token（支持单行元数据表作为常量读取；`{config.<key>}` 为工作流常量）。绑定模型与展开引擎共享，因此：

- 即使数据未挂载（CI/编辑器），`sample_pattern`/`pairs_pattern` **声明**也计数；
- 元数据列唯一键控每个实例时，`output` 中 `{meta.*}` 引用可绑定；常量列（`batch_{meta.batch}.tsv`）不扇出且保持标记（引擎避免静默重复输出竞争）；
- 单行元数据表为无歧义常量读取；
- `singleton = true` 仅抑制 `{meta.*}`——残留 `{sample}`/`{group}` 永远是缺陷且保持标记；
- scatter 绑定自身变量（对 `pair_id` scatter 不会隐藏未绑定 `{sample}`）；
- 扫描每个自由文本字段，包括 `log`、`script`、`benchmark`、钩子、环境变量值和字符串参数。Shell `${...}` 参数展开和注释绝不视为占位符。

[W045](../reference/glossary.md#diagnostic-codes) 标记声明 `script` 文件在解析路径不存在的规则——规则随后在执行时确定性失败，报解释器“无法打开文件”。这是 [E025](../reference/glossary.md#diagnostic-codes) 的 lint 镜像：validate 将同一条件报告为硬错误。候选为执行器运行文件——`scripts/gen.py` 等裸首 token，或解释器引导声明的脚本参数（`python scripts/gen.py`、`bash scripts/x.sh`、`/usr/bin/env python scripts/x.py`，含 `/usr/bin/python3`、`python3.11` 等带路径和版本后缀解释器）——在 `{config.*}` 展开后相对于工作流目录解析。独立值解释器标志（`python -X utf8`、`julia --threads auto`、`ruby --dump insns`、`env -u NAME`）连值消费；普通 `R` 的 `--file=FILE`/`-f FILE` 指明脚本本身（`Rscript` 两者均不支持，尽管 `Rscript --file FILE` 将 `FILE` 留作位置脚本）；内联代码/模块形式（`bash -c`/`-lc`、`python -c`/`-Bc`/`-m`、`perl -e`/`-ne`）无脚本文件；首 token 带路径且共享解释器基名（`scripts/R`、`scripts/env`）时，除非路径看似解释器位置（含 `bin`/`shims` 组件或 `/opt` 路径），否则视为裸脚本路径。shell 展开 token（`$PWD/…`、`~/…`、`$VAR`、反引号、未加引号通配符）、无可识别脚本文件形式（`python -m module`）和 `scratch = true` 规则相对脚本（锚定运行工作目录）跳过而非猜测；shell 引号包裹或转义的字面路径（含空格和括号）作为单一词解析，并按静态路径检查（`$`、反引号和 `{...}` 占位符即使在引号内仍为动态）。lint 需要工作流目录；无目录的裸配置调用保持静默。

[W046](../reference/glossary.md#diagnostic-codes) 标记工作流目录下已存在的具体（非通配符）声明输出，若为绝对目标或含 `..` 目标的符号链接——本地 CLI/Slurm 验证仅在目标存在时跟随链接（悬空目标作为缺失声明输出失败），而传输归档提取（bundle 提取、`oxo-flow pull`、Web 远程集群拉取）拒绝整个提取，Web 文件服务绝不跟随符号链接。`validate` 将同一条件报告为警告（退出 0），提供 `base_dir` 时 Web `POST /api/pipelines/validate` 也报告；`run` / 集群复用、落定和采用在运行时也警告。警告带修复建议（写普通文件 / 复制或 reflink，或仅关心归档传输时使用无 `..` 的相对树内符号链接）。lint 仅检查词法包含的既有输出：通配符/`output_pattern` 模板（如 `results/{sample}.bam`）、`scratch = true` 规则和运行时新建符号链接不检查；绝对声明输出由 `lint` 报告 W017，`..` 声明输出报告 E009。无工作流基础目录时 `lint` 静默，`lint --json` 在 `diagnostics` 数组携带警告。参见[符号链接输出策略](../how-to/run-on-cluster.md#symlink-outputs-policy)。

---

## 说明 {#notes}

- `lint` 与 `validate` 完全相同地评估[元数据契约](validate.md#metadata-contract-findings-meta-)（`META-001`–`META-012`）：错误发现使 `lint` 失败（退出码 1，计入 `error_count` 与 `passed`），警告计入 `warning_count`（及 `--strict`），发现出现在 `lint --json` 的 `metadata` 数组（人类可读输出每个发现一行）
- `lint` 与 `validate` 共享格式/DAG 检查（解析、E 类错误码、E024、W020 输入存在性、W042）并加最佳实践 lint 和秘密扫描，但它不是完整超集：它不重复 `validate` 依赖主机的可运行性门禁——静态环境规格预检（E019）、缺失脚本文件（E025；`lint` 报告警告 W045）、操作员偏好 E026、静态 GPU 选择 E002，以及 `SCI-AGG-RACE` / 数据检查建议。请与 `lint` 一起运行 [`validate`](validate.md)（或 `dry-run`）——它仍是可运行性门禁
- Lint 检查常见错误、缺失元数据和潜在性能问题
- 检查规则输入/输出模式和环境声明有效性
- 输入存在性（W020）及其他相对路径检查相对于工作流文件所在目录解析，而非调用时的当前工作目录，因此从父目录运行 `oxo-flow lint sub/pipeline.oxoflow` 与在 `sub/` 内运行会报告相同的发现结果
- 生产环境使用 `--strict` 确保高质量工作流定义

每条发现均带稳定代码（`E0xx` = 验证错误，`W0xx` = lint 警告）。完整代码索引及一行释义见[术语表 → 诊断代码](../reference/glossary.md#diagnostic-codes)。
