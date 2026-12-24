# 操作指南概览 {#how-to-guides-overview}

!!! info "中文翻译说明"
    本页由 coding agent 直接依据英文原文逐页翻译；命令、代码、路径和诊断标识符保持不变。如语义存在疑问，请以英文原文为准；欢迎提交术语或译文修正。

    [阅读英文原文](https://oxo-flow-docs.invalid/latest/how-to/)

操作指南是面向任务的配方，适合已经让 oxo-flow 运行起来、需要完成某项具体工作的读者 —— 编写某一类工作流、在集群上操作一次运行，或诊断一次失败。

每篇指南都设计为可独立阅读：它陈述问题、展示解决方案，并指向相关的命令或格式参考。如果你刚接触 oxo-flow，请先完成[教程](../tutorials/index.md)；如果你想浏览完整示例，请从[工作流画廊](../gallery/index.md)开始。

这些指南在导航中分为两个子组 —— **编写工作流**，用于设计 `.oxoflow` 文件；**运行与运维**，用于环境、执行、报告和维护。

---

## 编写工作流 {#authoring-workflows}

| 指南 | 内容涵盖 |
|-------|----------------|
| [创建工作流](create-workflow.md) | 从项目脚手架到 `[workflow]`、`[config]`、`[defaults]` 和规则各节的 `.oxoflow` 文件编写 |
| [在 Web 画布上构建](web-editor.md) | 在引导模式或画布模式下通过交互式节点画布编辑工作流，TOML 始终是唯一事实来源 |
| [编辑器配置](editor-setup.md) | 为 `.oxoflow` 文件配置编辑器 —— VS Code 扩展、普通 TOML 关联，以及基于模式的补全 |
| [从 Nextflow/Snakemake 迁移](migrate-from-nextflow-snakemake.md) | 使用 `oxo-flow import` 的端到端迁移路径：针对受支持确定性子集的决策树、门禁顺序和保真度检查清单 |
| [条件规则](conditional-rules.md) | 使用根据 `[config]` 求值的 `when` 表达式在执行时跳过规则 |
| [实验-对照配对](experiment-control-pairing.md) | 使用 `[[pairs]]` 以及 `{experiment}`、`{control}` 和 `{pair_id}` 占位符为每个病例展开规则 |
| [队列样本分组](cohort-sample-groups.md) | 使用 `[[sample_groups]]`、分组元数据和队列级聚合，对整个队列进行逐样本和逐组分析 |

---

## 运行与运维 {#running-operating}

| 指南 | 内容涵盖 |
|-------|----------------|
| [使用环境](use-environments.md) | 针对 conda、mamba、pixi、docker、singularity、venv 和 HPC 模块的实用配方，以及跨规则复用环境 |
| [在集群上运行](run-on-cluster.md) | 在 SLURM、PBS、SGE 和 LSF 以及 Kubernetes、AWS Batch、GCP Batch 和腾讯 Batch 上运行，使用 `run --profile` 或 `cluster submit` |
| [资源调优](resource-tuning.md) | 声明线程、内存、GPU 和磁盘；资源预算；CPU 超订警告；使用 DAG 指标 |
| [并发运行](concurrent-runs.md) | 跨工作目录和用户并发运行同一工作流，以及哪些内容共享、哪些按工作目录隔离 |
| [生成报告](generate-reports.md) | 基于执行事实生成 HTML、JSON、Markdown 和 PDF 报告，包括章节、模板和便于 R 使用的导出 |
| [故障排查](troubleshooting.md) | 解析、执行、通配符、环境、DAG 构建和检查点恢复的常见问题与修复方法 |
| [中国镜像](china-mirrors.md) | 为中国大陆网络配置软件包镜像（conda、PyPI、pixi、Docker、Cargo、Git） |
| [智能体安全与工作区纪律](agent-safety.md) | AI 智能体的操作契约：只读输入、快照加日志的变更方式，以及受保护数据树 |
| [桌面应用打包](desktop-app.md) | 桌面外壳如何工作，以及 `.app`、`.dmg`、`.deb`、`.rpm` 和 `.AppImage` 包如何构建 |

---

## 不确定从哪里开始？ {#not-sure-where-to-start}

如果你刚接触 oxo-flow，请从[教程](../tutorials/index.md)开始 —— 引导路径从[安装](../tutorials/installation.md)起始。如果你更擅长通过可运行的示例学习，请改为浏览[工作流画廊](../gallery/index.md)。
