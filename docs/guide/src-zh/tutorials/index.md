# 教程概览 {#tutorials-overview}

!!! info "中文翻译说明"
    本页由 coding agent 直接依据英文原文逐页翻译；命令、代码、路径和诊断标识符保持不变。如语义存在疑问，请以英文原文为准；欢迎提交术语或译文修正。

    [阅读英文原文](https://oxo-flow-docs.invalid/latest/tutorials/)

教程部分为所有刚接触 oxo-flow 的人提供引导式学习路径：既适合想先看一次工作流运行的初次使用者，也适合喜欢通过逐步构建示例来学习文件格式的流水线作者。

教程设计为按顺序完成 —— 每一篇都以前一页所学的技能为基础，并引入若干新概念。如果你已经知道自己需要完成的任务，[操作指南](../how-to/index.md)和[命令参考](../commands/index.md)改为按任务组织。

如果你的机器上还没有 `oxo-flow` 二进制，请从[安装](installation.md)开始。之后的所有内容都可以用文本编辑器和终端完成。

---

## 学习路径 {#learning-path}

| 教程 | 你将学到 | 前置条件 |
|----------|---------------------|---------------|
| [安装](installation.md) | 使用预构建发行包、Conda、Cargo、Docker 或源码安装 `oxo-flow` 二进制；验证安装并配置可选工具 | Linux 或 macOS；仅在用 Cargo 安装或从源码构建时需要 Rust 工具链 |
| [快速开始](quickstart.md) | 初始化项目，编写一个包含两条规则的工作流，然后验证、预览并运行它 —— 本页旨在五分钟内从零走到运行中的流水线 | 已安装 oxo-flow |
| [你的第一个工作流](first-workflow.md) | 使用 FastQC、fastp 和 MultiQC 从零构建 FASTQ 质控流水线：配置变量、按规则的环境、通配符样本展开和自动依赖 | 已安装 oxo-flow；双端 FASTQ 文件（或测试文件）；conda 或 mamba |
| [编写自定义脚本](custom-scripts.md) | 用 `script` 指令嵌入 Python、R 或 Bash 脚本：解释器检测、`{params.*}` 占位符，以及脚本修改如何使已完成的规则失效 | 已安装 oxo-flow；示例环境需要 conda 或 mamba |
| [环境管理](environment-management.md) | 八种环境后端、为每条规则声明环境、在一个工作流中混用后端，以及检查环境就绪状态 | 已安装 oxo-flow |
| [变异检测流水线](variant-calling.md) | 从原始 FASTQ 文件到过滤后 VCF，构建配对肿瘤-正常体细胞变异检测流水线：多环境、`[[pairs]]` 展开、资源覆盖、重试和报告 | 已安装 oxo-flow；由你提供的肿瘤-正常 FASTQ 文件、已建索引的参考基因组和资源 VCF；conda 或 mamba |

---

## 教程之后 {#after-the-tutorials}

完成学习路径后，指南的其他部分就向你敞开了：

- [工作流画廊](../gallery/index.md) —— 17 个完整、经过验证的示例工作流，从最小规则到参考规模的流水线。
- [操作指南](../how-to/index.md) —— 面向任务的配方，涵盖真实运行的编写、运维和故障排查。
- [命令参考](../commands/index.md) —— 每一个 CLI 子命令、其选项及其退出码。
- [架构与设计](../reference/index.md) —— 引擎、环境、Web 平台和 AI 助手在底层如何工作。
