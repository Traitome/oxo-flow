# oxo-flow test {#oxo-flow-test}







!!! info "中文翻译说明"
    本页由 coding agent 直接依据英文原文逐页翻译；命令、代码、路径和诊断标识符保持不变。如语义存在疑问，请以英文原文为准；欢迎提交术语或译文修正。

    [阅读英文原文](https://traitome.github.io/oxo-flow/latest/commands/test/)

以测试模式运行工作流：验证 + lint + `dry-run`（+ 可选深度检查）。

## 用法 {#usage}

```
oxo-flow test [OPTIONS] <WORKFLOW>
```

## 说明 {#description}

对工作流执行完整预检：

1. **验证**——语法和语义正确性
2. **Lint**——最佳实践检查（缺少描述、日志等警告）
3. **Dry-run**——预览执行计划而不运行命令
4. **深度检查**（带 `--deep`）——脚本文件、环境定义文件、system 后端二进制和参考数据

使用 `--deep` 时，初步验证和 dry-run 步骤会跳过静态环境规范预检，使环境定义文件保持 D002 警告（文件可能在仓库外提供）；深度检查改为报告它们。

这是执行工作流前提前发现问题的推荐命令。

---

## 选项 {#options}

| 选项 | 短参数 | 默认值 | 说明 |
|---|---|---|---|
| `--output` | — | — | 运行后要验证的输出文件路径（文件不存在时以退出码 1 失败） |
| `--run` | — | — | 验证和 lint 后执行工作流（真实运行） |
| `--jobs` | `-j` | `1` | 并行任务数（仅配合 `--run`） |
| `--samples` | — | — | 与 [`run`](run.md#options) 相同样本选择语义：`@path` **替换**工作流样本，`+@path` **追加**；名称**过滤**（工作流未声明样本时**声明**），`first:N` 和 `ready` **过滤**。可重复、逗号分隔 |
| `--workdir` | `-d` | — | 测试运行工作目录（默认：工作流文件目录） |
| `--profile` | — | — | `--run` 步骤执行 profile（与 `run` 合并语义相同） |
| `--target` | `-t` | — | 只运行特定目标规则（可重复、前缀匹配）——适用于 `--run` 步骤 |
| `--timeout` | — | `0` | 每任务超时秒数（0 = 禁用）——适用于 `--run` 步骤 |
| `--retry` | — | `0` | 失败任务重试次数——适用于 `--run` 步骤 |
| `--keep-going` | `-k` | — | 任务失败后继续执行——适用于 `--run` 步骤 |
| `--deep` | — | — | 执行深度健康检查（脚本文件、env YAML、后端二进制文件、参考数据） |

---

## 深度检查（`--deep`） {#deep-checks-deep}

`--deep` 检测**流水线腐化**——工作流引用但已不存在的文件和工具。没有它，半年前的工作流可能在运行数小时后才失败；有了它，几秒内即可发现问题：

```
$ oxo-flow test pipeline.oxoflow --deep
  Scripts:
    ✗ script file not found: scripts/seurat_analysis.R (rule: clustering_analysis) [D001]
      hint: add the file to the repository or fix the path
  Environments:
    ⚠ conda environment YAML not found: envs/seurat.yaml (rule: clustering_analysis) [D002]
  Binaries:
    ✓ 2 command(s) found in PATH
  References:
    ⚠ reference path not found: /data/references/GRCh38/genome.fa (rule: bwa_mem2_align) [D004]

Deep check summary: 1 error, 3 warnings
```

### 检查类别 {#check-categories}

| 代码 | 严重性 | 检查 | 原因 |
|---|---|---|---|
| `D001` | error | 脚本文件存在（`script =` 首个 token、`Rscript scripts/x.R` 等普通解释器调用、显式路径命令） | 缺失脚本会在运行时确定性失败 |
| `D002` | warning | 环境定义存在（conda/mamba YAML、venv 目录、`venv_requirements`、`pixi.toml`） | 环境文件可能在仓库外提供 |
| `D003` | warning | system 后端二进制文件位于 `PATH` 中 | PATH 因机器而异（HPC 模块系统、容器） |
| `D004` | warning | 参考数据存在（命令使用的路径型 `[config]` 值、`reference_dir` 派生工具索引、`[[references]]` 输出） | 数据可能稍后到达——见增量到达 |
| `D005` | warning | 生物学头部契约匹配 `[rules.types]` 注解（仅对已存在且声明 `[types.*]` 规范或类型表达式的文件——例如 FASTQ read groups、BAM 排序顺序、VCF 参考构建） | 头部内省基于证据；不匹配是数据级契约违规，而非工作流错误 |
| `D006` | warning | `[[reference_db]]` 条目声明的 `checksum` 与磁盘参考文件匹配（仅当条目声明 `checksum` 且本地 `source` 路径存在） | 声明校验和不再匹配文件是静默的可复现性/来源证明失败 |

Shell 命令和显式路径探测相对于工作流文件目录（或 `--workdir`）解析，与执行器运行它们的基准相同。相对 `script =` 文件是例外：运行工作目录不同时，执行器会将其锚定到工作流目录，因此 D001 也在那里判断（`scratch = true` 规则保留 `--workdir`）。`{config.x}` 占位符会展开；仍含 `{sample}` 通配符或 shell 展开（`$PWD`、`~`）的路径会跳过，并由 `validate`/`dry-run` 报告。

在 `--deep` 下，D001 检查负责声明的 `script =` 文件存在性（也扫描 `shell` 中的普通解释器调用，并按执行器基准解析脚本文件），因此组合验证步骤不应用计划时 [E025](../reference/glossary.md#diagnostic-codes) 门禁——否则第一步会抢先于深度检查。普通 `oxo-flow validate` 仍会将缺失 `script =` 文件报告为 E025。

### 被 when 门控的规则 {#when-gated-rules}

当前 `[config]` 下 `when` 门禁静态为 false 的规则绝不执行，因此深度检查**完全跳过**它——不会为仅跳过规则会访问的路径产生 D001–D006 发现，其 shell token 也不会触发 `reference_dir` 派生工具索引探测（门禁判定来自引擎自身条件求值器，与就绪检查使用同一调用）。引用 `{sample}` 通配符或 `{meta.*}` 列的门禁在展开时按实例决定，无法在原始工作流文件上判断，因此这些规则保留其发现。

### 机器可读输出 {#machine-readable-output}

使用 `--json` 时，stdout 输出一个组合 JSON 文档——`steps` 数组覆盖**所有**步骤（validate / lint / dry-run，`--deep` 时含 `deep-check`，`--run` 时含 `run`，检查 `--output` 时含 `output`），并在 `reports` 下提供每步子文档（当前为 `deep-check`），使 CI 可从任一表面门禁。文档还携带 `workflow` 路径和聚合 `status`：

```bash
oxo-flow test pipeline.oxoflow --deep --json | jq '.reports."deep-check"'
# { "command": "deep-check", "diagnostics": [...], "error_count": 1,
#   "warning_count": 3, "passed": false }
```

每个诊断包含 `severity`、`code`、`message`、`rule`、`suggestion` 和 `path` 字段。在 `code == "D001"` 时使 CI 失败——警告因机器而异，不应用于门禁。

### `--deep` 刻意不检查的内容 {#what-deep-deliberately-does-not-check}

- 只探测**每行第一个命令**的二进制；不解析 `&&`/`|`/`;` 流水线。
- 不解析行内代码表达式中的脚本路径（`Rscript -e "rmarkdown::render('templates/x.Rmd')"`）——只处理普通解释器调用。Shell 内建命令和 coreutils（`echo`、`mkdir`、`cat`、`grep` 等）绝不探测。
- 不检查容器镜像（`docker`、`singularity`）和模块名称——它们不是仓库文件。

---

## 示例 {#examples}

### 快速预检 {#quick-pre-flight-check}

```bash
oxo-flow test pipeline.oxoflow
```

### 运行包括执行在内的完整测试套件 {#run-the-full-test-suite-including-execution}

```bash
oxo-flow test pipeline.oxoflow --run -j 4 --output results.txt
```

### 试点前健康检查流水线 {#health-check-a-pipeline-before-piloting-it}

```bash
oxo-flow test pipeline.oxoflow --deep
oxo-flow test pipeline.oxoflow --deep --json   # CI preflight gate
```

## 退出码 {#exit-codes}

- `0`——所有检查通过（警告不失败；因输入缺失而标记跳过的可选规则不会使 dry-run 步骤失败）
- `1`——验证、lint 或 `D001` 深度检查发现（见上文）；`--run` 步骤失败、缺少 `--output` 文件或 dry-run 拒绝（E011 shell 安全阻止、缺少必需源输入）也退出 `1`

通用 `run` 退出码契约见 [`run`](run.md#exit-codes)。

## 另请参阅 {#see-also}

- [oxo-flow validate](validate.md)——仅验证
- [oxo-flow lint](lint.md)——仅 lint
- [oxo-flow dry-run](dry-run.md)——预览执行
- [oxo-flow env](env.md)——检查环境后端

!!! note "不要与 `oxo-flow ai test` 混淆"

    此命令测试**工作流**（validate + lint + dry-run，可选 `--deep` 和 `--run`）。独立的 `oxo-flow ai test` 命令测试**AI 集成本身**（提供方连接、生成、分析）——见 [AI 驱动 CLI](../reference/ai-cli.md)。
