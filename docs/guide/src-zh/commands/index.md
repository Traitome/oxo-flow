# 命令参考概览 {#command-reference-overview}

!!! info "中文翻译说明"
    本页由 coding agent 直接依据英文原文逐页翻译；命令、代码、路径和诊断标识符保持不变。如语义存在疑问，请以英文原文为准；欢迎提交术语或译文修正。

    [阅读英文原文](https://oxo-flow-docs.invalid/latest/commands/)

`oxo-flow` 二进制提供 41 个子命令。本部分为每个子命令提供一个页面，记录其用法、参数、选项、退出码和示例，并按命令所服务的任务分组。

每个命令都接受全局标志（`--verbose`、`--quiet` 和 `--no-color`，`--json` 在支持它的命令上可用）；每个页面说明其接受哪些标志。如需对最常用命令的引导式介绍，请改为从[教程](../tutorials/index.md)开始。

使用下表按任务直接跳转到命令，或滚动到与你正在做的事情匹配的子组。

---

## 按任务查找命令 {#find-a-command-by-task}

| 任务 | 命令 |
|------|----------|
| 运行工作流 | [`oxo-flow run`](run.md)、[`oxo-flow dry-run`](dry-run.md)、[`oxo-flow resume`](resume.md) |
| 观察或检查运行 | [`oxo-flow status`](status.md)、[`oxo-flow wait`](wait.md)、[`oxo-flow debug`](debug.md)、[`oxo-flow clean`](clean.md) |
| 启动或验证项目 | [`oxo-flow init`](init.md)、[`oxo-flow validate`](validate.md)、[`oxo-flow lint`](lint.md)、[`oxo-flow test`](test.md)、[`oxo-flow diff`](diff.md)、[`oxo-flow touch`](touch.md) |
| 生成或格式化工作流 | [`oxo-flow template`](template.md)、[`oxo-flow format`](format.md)、[`oxo-flow ai`](ai.md) |
| 管理环境 | [`oxo-flow env`](env.md) |
| 在集群或批处理中运行 | [`oxo-flow cluster`](cluster.md)、[`oxo-flow batch`](batch.md) |
| 报告和证明结果 | [`oxo-flow report`](report.md)、[`oxo-flow provenance`](provenance.md)、[`oxo-flow lock`](lock.md)、[`oxo-flow audit`](audit.md) |
| 转换或共享工作流 | [`oxo-flow import`](import.md)、[`oxo-flow export`](export.md)、[`oxo-flow export-dsl`](export-dsl.md)、[`oxo-flow export-cwl`](export-cwl.md)、[`oxo-flow publish`](publish.md)、[`oxo-flow pull`](pull.md)、[`oxo-flow verify-data`](verify-data.md) |
| 可视化 DAG | [`oxo-flow graph`](graph.md) |
| 启动 Web 服务器 | [`oxo-flow serve`](serve.md)、[`oxo-flow runs`](runs.md) |
| 查阅诊断或知识 | [`oxo-flow diagnostics`](diagnostics.md)、[`oxo-flow knowledge`](knowledge.md) |
| 准备智能体工作区 | [`oxo-flow agent-docs`](agent-docs.md)、[`oxo-flow info`](info.md)、[`oxo-flow config`](config.md)、[`oxo-flow schema`](schema.md)、[`oxo-flow completions`](completions.md)、[`oxo-flow license`](license.md) |

---

## 核心执行 {#core-execution}

| 命令 | 用途 |
|---------|---------|
| [`oxo-flow run`](run.md) | 执行工作流 |
| [`oxo-flow dry-run`](dry-run.md) | 预览执行而不运行任何命令（别名 `plan`），包括当检查点存在时的增量计划 |
| [`oxo-flow resume`](resume.md) | 从检查点文件恢复被中断的工作流 |
| [`oxo-flow status`](status.md) | 显示检查点文件中的执行状态，可选择显示逐规则耗时 |
| [`oxo-flow wait`](wait.md) | 阻塞直至工作目录中的运行结束，然后报告其结果 |
| [`oxo-flow runs`](runs.md) | 管理 Web 运行创建的逐运行工作区目录树 |
| [`oxo-flow clean`](clean.md) | 清理工作流输出和临时文件 |
| [`oxo-flow debug`](debug.md) | 显示每条规则及其完全解析的 shell 命令、输出和依赖 |
| [`oxo-flow completions`](completions.md) | 为 oxo-flow 生成 shell 补全 |

---

## 编写与验证 {#authoring-validation}

| 命令 | 用途 |
|---------|---------|
| [`oxo-flow init`](init.md) | 初始化新的工作流项目，包含入门 `.oxoflow` 文件、目录结构和 `.gitignore` |
| [`oxo-flow validate`](validate.md) | 验证 `.oxoflow` 工作流文件：TOML 语法、规则定义，以及包括环检测在内的 DAG 构建 |
| [`oxo-flow lint`](lint.md) | 对 `.oxoflow` 文件运行最佳实践 lint 检查 |
| [`oxo-flow format`](format.md) | 将 `.oxoflow` 文件重新格式化为规范 TOML 形式，默认就地修改（`-o` 写到其他位置，`--check` 只做校验） |
| [`oxo-flow template`](template.md) | 从预定义模板或通过 AI 生成工作流 |
| [`oxo-flow ai`](ai.md) | AI 状态、自检、设置以及三层工作流解释 |
| [`oxo-flow touch`](touch.md) | 将工作流输出标记为最新，而不重新执行规则 |
| [`oxo-flow diff`](diff.md) | 比较两个 `.oxoflow` 工作流文件并显示差异 |
| [`oxo-flow schema`](schema.md) | 输出 `.oxoflow` 格式的 JSON Schema |

---

## 环境与集群 {#environments-cluster}

| 命令 | 用途 |
|---------|---------|
| [`oxo-flow env`](env.md) | 管理软件环境：列出后端或工作流环境、检查就绪状态、创建，以及清理共享存储 |
| [`oxo-flow cluster`](cluster.md) | 管理集群作业提交与监控：写入作业脚本、检查状态、取消，以及获取日志 |
| [`oxo-flow batch`](batch.md) | 跨多个条目并行执行命令模板 |

---

## 分析与报告 {#analysis-reporting}

| 命令 | 用途 |
|---------|---------|
| [`oxo-flow report`](report.md) | 从工作流执行生成报告，包括规范化的资源账本 |
| [`oxo-flow provenance`](provenance.md) | 使用存储的校验和验证输出文件完整性、比较检查点、对运行进行证明，或导出 RO-Crate |
| [`oxo-flow audit`](audit.md) | 离线验证哈希链审计导出，无需访问数据库 |
| [`oxo-flow lock`](lock.md) | 生成或验证工作流级锁文件（`oxo-flow.lock`） |
| [`oxo-flow diagnostics`](diagnostics.md) | 列出诊断目录：运行时失败模式和 `SCI-*` 规则 |
| [`oxo-flow knowledge`](knowledge.md) | 查询内置知识库（Bioconda、nf-core、技能、文档） |

---

## 数据与图 {#data-graph}

| 命令 | 用途 |
|---------|---------|
| [`oxo-flow import`](import.md) | 转译 Nextflow DSL2 或 Snakemake 流水线，或导入 `CITATION.cff` 的 `[citation]` 表 |
| [`oxo-flow export`](export.md) | 将工作流导出为容器定义、独立 TOML 文件或 `CITATION.cff` 文件 |
| [`oxo-flow export-dsl`](export-dsl.md) | 将 `.oxoflow` 工作流导出回 Nextflow DSL2（往返子集） |
| [`oxo-flow export-cwl`](export-cwl.md) | 将具体的 `.oxoflow` 工作流导出为 CWL v1.2 以便归档 |
| [`oxo-flow graph`](graph.md) | 输出工作流 DAG，以便以终端、DOT、树、Mermaid 或 metro 地图格式可视化 |
| [`oxo-flow verify-data`](verify-data.md) | 根据供应商的 md5 sidecar 验证数据树 |
| [`oxo-flow pull`](pull.md) | 拉取已发布的包，或从远程源克隆工作流仓库 |
| [`oxo-flow publish`](publish.md) | 将工作流及其环境文件打包为可验证的归档 |
| [`oxo-flow test`](test.md) | 运行工作流的预检（validate、lint、dry-run、可选的深度检查），并可选择执行它 |

---

## 平台与 Web {#platform-web}

| 命令 | 用途 |
|---------|---------|
| [`oxo-flow serve`](serve.md) | 启动 Web 界面服务器 |
| [`oxo-flow info`](info.md) | 从工作流文件推导目录元数据 |
| [`oxo-flow agent-docs`](agent-docs.md) | 将面向智能体的文档（`AGENTS.md`、`CLAUDE.md`、`SKILL.md`）脚手架到项目中 |
| [`oxo-flow config`](config.md) | 检查并管理工作流配置 |
| [`oxo-flow license`](license.md) | 验证或显示许可状态 |
