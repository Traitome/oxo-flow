# 架构与设计概览 {#architecture-design-overview}

!!! info "中文翻译说明"
    本页由 coding agent 直接依据英文原文逐页翻译；命令、代码、路径和诊断标识符保持不变。如语义存在疑问，请以英文原文为准；欢迎提交术语或译文修正。

    [阅读英文原文](https://oxo-flow-docs.invalid/latest/reference/)

架构与设计部分解释 oxo-flow 在底层如何工作：它编译的工作流语言、DAG 与执行引擎、环境与调度器后端、Web 平台与编辑器集成、AI 助手，以及适用于整个系统的安全和参考资料。

这些页面面向希望精确理解某项功能的流水线作者、需要推敲执行过程的运维人员，以及参与引擎、Web 服务器或编辑器工作的贡献者或集成者。其中大多是参考资料 —— 当你需要了解某项行为如何表现或为何如此设计时，再阅读对应页面。

如果你正在学习 oxo-flow，请改为从[教程](../tutorials/index.md)开始。页面在导航中分为五个子组：工作流语言、执行引擎、Web/API/编辑器界面、AI 助手，以及安全与通用参考。

---

## 工作流语言 {#workflow-language}

| 页面 | 记录内容 |
|------|-------------------|
| [工作流格式](workflow-format.md) | 完整的 `.oxoflow` TOML 规范：语法规则、各节和设计原则 |
| [通配符](wildcards.md) | 将 `{wildcard}` 占位符按模式展开为具体任务 |
| [工作流版本管理](versioning.md) | 跨来源证明、模块组合和工作流生态的“git ref 即版本”模型 |

---

## 执行引擎 {#execution-engine}

| 页面 | 记录内容 |
|------|-------------------|
| [系统架构](architecture.md) | 架构地图：工作区 crate、工作流生命周期、展开、执行、调度，以及 Web 和 AI 子系统 |
| [DAG 引擎](dag-engine.md) | 依赖解析、拓扑排序、并行分组、关键路径、优先级调度和死锁检测 |
| [环境系统](environment-system.md) | 环境解析与设置、后端实现、解析器顺序，以及环境标识与工作流锁 |
| [执行后端](execution-backends.md) | 静态计划，以及将其映射到本地和远程调度器的 `ExecutorBackend` trait |
| [云存储](cloud-storage.md) | 通过可插拔存储后端透明读写 `s3://`、`gs://` 和 `az://` URI |
| [插件系统](plugin-system.md) | 编译期插件 trait、注册表和清单完整性检查（截至 v0.39.0 可解析但尚未生效） |
| [诊断引擎](diagnostics-engine.md) | 确定性、非 AI 的失败分析：运行时失败模式和 `SCI-*` 科学预检目录 |
| [报告系统](reporting-system.md) | 可组合的报告章节、核心类型，以及 HTML、JSON 和 PDF 输出 |
| [运行谱系](run-lineage.md) | 运行及其各次尝试的持久 id、检查点旁的记录，以及其他工具可以依赖的内容 |
| [图子命令设计](graph-subcommand.md) | `oxo-flow graph` 背后的读者角色、粒度阶梯、格式矩阵和不变式 |

---

## Web、API 与编辑器 {#web-api-editors}

| 页面 | 记录内容 |
|------|-------------------|
| [Web API](web-api.md) | REST API：约定、端点、结构化错误、身份验证和生成的 OpenAPI 规范 |
| [Web 系统架构](web-system-architecture.md) | Web 控制平面：设计原则、领域模块、SPA 交互模式和前端技术栈 |
| [GA4GH WES 界面](ga4gh-wes.md) | 在 `/ga4gh/wes/v1/...` 下提供的八个 GA4GH WES 1.1.0 操作，以及其有记录的偏差 |
| [Webhook](webhook.md) | webhook 客户端及其针对工作流和规则执行事件的 JSON 通知 |
| [DAG 编辑 API](dag-edit-api.md) | 位于 Web 画布背后、支持 TOML 往返、校验和撤销/重做的程序化 DAG 编辑 |
| [VS Code 扩展](vscode-extension.md) | 第一方 `traitome.oxo-flow` 扩展：语法、补全、诊断、格式化和 CLI 命令 |

---

## AI 助手 {#ai-companion}

| 页面 | 记录内容 |
|------|-------------------|
| [AI 驱动的 CLI](ai-cli.md) | 可选的 AI 功能：提供方、`template --ai`、`ai explain`、AI 辅助的校验与 lint，以及配置 |
| [AI 翻译层](ai-translation.md) | 将自然语言意图通过确定性 Core API 端点翻译为经过校验的 `.oxoflow` 流水线 |
| [评估 AI 功能](ai-eval.md) | `eval/` 中用于评估各 AI 界面的自包含基准 |
| [自定义技能](custom-skills.md) | 用户自定义的知识与 MCP 工具技能，及其格式、发现和激活 |

---

## 安全与参考 {#security-reference}

| 页面 | 记录内容 |
|------|-------------------|
| [安全模型](security.md) | 七层纵深防御，从 shell 注入防护到租户执行隔离 |
| [许可](license.md) | 逐 crate 的许可模型（包括 `oxo-flow-web` 的双重许可）以及许可证验证 |
| [术语表](glossary.md) | 整套文档中使用的关键术语、概念和诊断码 |
| [中国网络镜像](china-mirrors.md) | 针对中国大陆网络的可达性发现和推荐镜像栈 |
