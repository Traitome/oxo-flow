# 从 Nextflow 或 Snakemake 迁移 {#migrating-from-nextflow-or-snakemake}





!!! info "中文翻译说明"
    本页由 coding agent 直接依据英文原文逐页翻译；命令、代码、路径和诊断标识符保持不变。如语义存在疑问，请以英文原文为准；欢迎提交术语或译文修正。

    [阅读英文原文](https://traitome.github.io/oxo-flow/latest/how-to/migrate-from-nextflow-snakemake/)

本指南介绍从现有 Nextflow DSL2 或 Snakemake 流水线迁移到可运行 oxo-flow 工作流的端到端路径。假定你已阅读 [`oxo-flow import` 参考](../commands/import.md)；本页关注迁移规划与结果验证。

**不承诺语义等价。** 导入器翻译确定性子集，其余均以具名错误拒绝。导入成功意味着工作流结构有效，并不意味着对每种工具和数据集都能复现源引擎行为。

## 1. 选择迁移路径 {#1-choose-the-migration-path}

编写任何内容前先使用此决策树：

1. **源符合支持子集时导入。** 运行 `oxo-flow import` 并阅读警告。如果每条警告都是元数据说明（tag/label/publishDir），且每个构造都在[支持表](../commands/import.md#what-is-translated)中，则生成的工作流是忠实的确定性翻译，可以验证并运行。
2. **源依赖动态逻辑时手工高保真移植。** Groovy channel 运算符、闭包、`params` 连接、Snakemake `run:` / `script:` 主体、lambda 和动态资源没有确定性映射。使用[社区移植手册](https://oxo-flow-community.github.io/about/porting/)手工移植这些规则。
3. **已有社区移植时复用。** 编写新移植前先搜索[流水线目录](https://oxo-flow-community.github.io/pipelines/)。目录条目带有 `engine`、`origin` 和 `source.repo` 元数据，可检查上游是否已覆盖。

常见结果是混合方案：导入静态骨架，再手工移植动态步骤，并在 `.oxoflow` 文件中连接。

## 2. 端到端工作流 {#2-end-to-end-workflow}

### 2.1 盘点源 {#21-inventory-the-source}

列出 process/rule、文件输入/输出、环境、资源指令和任何动态构造。将其视为第 4 节的保真清单。标出导入器会拒绝的构造，以规划手工工作。

### 2.2 导入 {#22-import}

```bash
oxo-flow import main.nf -o pipeline.oxoflow
# or
oxo-flow import Snakefile -o pipeline.oxoflow
```

警告进入 stderr；硬错误表示未写入输出文件。继续前在源中解决每个错误（或规划手工移植）。

### 2.3 分类并修复 {#23-triage-and-fix}

阅读每条警告。常见警告：

- `label` / `publishDir` —— 不导入 `nextflow.config` 资源设置和输出发布。请显式设置 `resources` 并复制输出。
- `task.ext.when` —— 接受标准 nf-core 门禁，但规则无条件运行。如果门禁重要，请添加 oxo-flow `when`。
- `stub` —— 仅测试主体，刻意忽略。
- sink rule 已丢弃（Snakemake `rule all`）—— 预期行为；生产规则保留。

### 2.4 运行静态门禁 {#24-run-the-static-gates}

```bash
oxo-flow validate pipeline.oxoflow
oxo-flow lint pipeline.oxoflow
oxo-flow dry-run pipeline.oxoflow
```

| 门禁 | 捕获 | 不捕获 |
|---|---|---|
| `validate` | 模式/格式错误、DAG 环、通配符来源（W024）、BioType（`TYPE-*`）不匹配、未定义 `env_group` 引用 | 缺失文件、错误工具标志、科学有效性 |
| `lint` | 最佳实践问题（`W0xx`）：未绑定通配符、弃用键、输出冲突、不安全路径 | 运行时行为 |
| `dry-run` | 解析后命令预览、缺失输入、资源总计、扇出计划、集群/临时目录问题 | 工具是否接受命令 |

三者都是静态的：都不执行工具，也不证明与源流水线等价。各自使用 `--json` 获得机器可读报告。

### 2.5 手工修复环境、资源和运行时开关 {#25-fix-environments-resources-and-runtime-knobs-by-hand}

导入器看不到 `nextflow.config` profile 或 Snakemake 命令行资源覆盖。首次真实运行前：

- **环境** —— 检查每个 `environment = { … }`：conda/容器规范是源中的字面字符串；HPC `modules` 仅在未声明其他后端时映射。
- **资源** —— 映射 `cpus`/`memory`/`time`/`disk`/`queue`/`retries`；不映射 label 和 `nextflow.config` 派生的限制。请在 `resources` 中设置。
- **通配符和样本** —— 声明 `{sample}`/`{group}` 值来源（`sample_pattern`、`[[sample_groups]]`、`[[pairs]]` 或 `[[values]]`）。无声明来源的通配符是 W024 警告而非错误，运行时保持字面量。
- **临时目录** —— 使用 `[engine] tmp_dir`（或每次调用 `OXO_FLOW_TMPDIR`）将大型临时文件移出系统卷。
- **集群** —— 编写包含调度器队列和限制的 `profiles/<name>.toml`，然后使用 `oxo-flow run --profile <name>`。导入器不生成 profile。
- **来源** —— 需要在检查点记录 SHA-256 输出校验和时添加 `--provenance`。

```bash
oxo-flow run pipeline.oxoflow --provenance
oxo-flow provenance verify .oxo-flow/checkpoint.json
```

### 2.6 先试验再扩展 {#26-pilot-then-scale}

先运行小子集（`--samples first:2`），检查报告快照，再扩展。导入警告和试运行输出是捕获错误翻译路径成本最低的位置。

## 3. 支持子集与硬错误契约 {#3-supported-subset-and-hard-error-contract}

权威的逐构造表格见 [`oxo-flow import`](../commands/import.md#what-is-translated)。摘要：

| 区域 | Nextflow DSL2 | Snakemake |
|---|---|---|
| 单元 | `process` 块 | `rule` 块 |
| I/O | `path`/`file` channel、字面量模式、工作流连接（call/pipe/upstream/emit） | 带引号字面量、fan-OUT `expand`（输出携带相同通配符）、`rules.X.output` |
| 资源 | `cpus`、`memory`、`time`、`disk`、`queue`、`maxRetries`、`scratch` | `threads`、`priority`、`retries`、`resources`（mem/time/gpu/disk；裸 `runtime`/`time` 整数单位为秒） |
| 环境 | 字面量 `conda`/`container`、`module`、`env` | `conda`/`container`/`singularity`/`envmodules`、`envvars`（仅 `NAME: value` 赋值；裸名称为硬错误 —— 声明值或使用 `OXO_FLOW_ENV_PASSTHROUGH`） |
| 脚本 | `$task.cpus`、输入变量、`meta.id`、`task.ext.args/prefix`、`def` args/prefix 前导 | `{input}`/`{output}`/`{wildcards.X}`/`{threads}`/`{log}`/`{benchmark}` |
| 元数据 | `tag` 忽略；`label`/`publishDir` 警告 | `log`/`benchmark` 映射 |
| Sink 规则 | 不适用 | `rule all` 丢弃并警告 |

其他一切都是**指名构造的硬错误**（解析级错误带源码行号）—— 动态资源、channel 运算符、`include`、`params`、`run:`/`script:` 主体、lambda、目录输出、动态容器、带索引输入元组、未解析插值、未知指令，以及 **fan-in/混合输出**（通配符输入没有匹配的输出通配符，例如 `expand(...)` 馈入一个常量输出；或通配符扇出的输出还包含每个实例都会覆盖的常量路径）。请使用引擎的 `expand_inputs` 扇入构造或手工移植。导入器绝不会写入无法翻译的工作流，返回前会解析并对生成的 TOML 进行静态验证。

## 4. 保真清单 {#4-fidelity-checklist}

宣布迁移完成前验证：

- [ ] **分支与条件** —— 每个 `when`/`wildcard_constraints`/门禁均已翻译或手工移植；没有规则运行或跳过方式偏离源意图。
- [ ] **工具与版本** —— 每条规则的 conda/容器规范指定与源相同的工具版本系列；label 派生资源已显式写入。
- [ ] **文件命名** —— 每个输出都是具体文件名或锚定输入/`meta.id` 的表达式；手工编辑后没有残留裸 glob。
- [ ] **输入与通配符** —— 已声明样本域；生产规则的 `validate` 无未绑定通配符（`W024`）警告。
- [ ] **资源与调度** —— 线程/内存/时间/磁盘/队列/重试与源 profile 匹配；`dry-run` 显示可行总计。
- [ ] **输出与发布** —— `publishDir` 行为通过显式复制或 `export` 复现；下游期望发布路径时，输出不会静默留在工作目录。
- [ ] **来源与报告** —— 需要处启用 `--provenance`，报告快照包含预期规则。
- [ ] **试验运行** —— 1–2 样本运行完成，报告与源流水线预期构件匹配。

## 5. 社区路径 {#5-community-path}

目录和移植手册由 oxo-flow 社区维护：

- [移植手册](https://oxo-flow-community.github.io/about/porting/) —— 导入器拒绝构造的高保真手工移植指南。
- [流水线目录](https://oxo-flow-community.github.io/pipelines/) —— 精心筛选的移植，均带 `engine`、`origin` 和 `source.repo` 元数据。

移植前检查目录：已有条目可能已覆盖上游流水线。如果移植新内容，请以相同元数据回馈贡献，让下一次迁移能找到。

**兼容性注意事项。** 社区移植手册目前固定于较旧引擎（0.12.0）。运行前请对照当前[工作流格式参考](../reference/workflow-format.md)验证其中语法；手册是指南，不是版本匹配规范。

## 6. 本指南不承诺 {#6-what-this-guide-does-not-promise}

- 不与 Nextflow 或 Snakemake 语义等价。
- 不支持 Groovy/Python 求值、网络获取或动态代码。
- 不自动转换 `nextflow.config` profile、`label` 或 `publishDir` 行为。
- 成功导入只是结构起点；科学正确性仍需审阅以及 validate → lint → dry-run → 试验流程。
- 反向通道同样存在：`oxo-flow export-dsl` 将解析后的工作流导出回 Nextflow DSL2，范围与导入器接受的子集相同（参见 [export-dsl](../commands/export-dsl.md)）；子集之外的构造为硬错误，绝不会静默丢失。具体工作流还可归档导出 CWL v1.2（[export-cwl](../commands/export-cwl.md)）—— 它是声明记录，不是迁移通道。
