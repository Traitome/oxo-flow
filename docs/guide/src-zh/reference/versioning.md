# 工作流版本化 {#workflow-versioning}





!!! info "中文翻译说明"
    本页由 coding agent 直接依据英文原文逐页翻译；命令、代码、路径和诊断标识符保持不变。如语义存在疑问，请以英文原文为准；欢迎提交术语或译文修正。

    [阅读英文原文](https://traitome.github.io/oxo-flow/latest/reference/versioning/)

oxo-flow 的版本模型是 **“git ref 即版本”**：工作流是 git 仓库，每个工作流版本都是不可变 git 提交，以 SHA 或指向它的标签标识。该模型贯穿引擎、模块组合和工作流生态三层，因此版本化不是命名约定，而是 oxo-flow 记录、组合和发布工作流方式中被强制执行的属性。

## 支柱 1——来源证明：结果知道其工作流版本 {#pillar-1-provenance-results-know-their-workflow-version}

运行开始时，引擎解析包含工作流的 git 仓库的 **HEAD 提交 SHA**，存入检查点（`workflow_git_sha`）。它还记录运行时读取的工作流文件的**内容摘要**（`workflow_content_hash`，即顶层文件的 `sha256:<hex>`），以及工作流文件是否有**未提交修改**的标记（`workflow_git_dirty`，来自限定于工作流文件的 `git status --porcelain`）。因此，每个输出文件、基准和报告快照都可审计到生成它的确切工作流版本。

对于由 `[[include]]` 模块构建的工作流，内容哈希只覆盖顶层文件：完整身份是该文件加上单独记录的 include 解析（`include_resolutions`，每个 include 的检出 SHA），因此即使 `workflow_content_hash` 本身不变，固定模块内容的变化仍会在那里捕获。

- 设计上尽力而为：在 git 仓库外运行会省略 SHA 和 dirty 字段，且绝不影响运行——普通目录仍完全支持实验，一旦工作流提交即可进行版本审计。
- 仅 HEAD SHA 无法区分**同一**未提交工作流文件的两次运行。当 `workflow_git_dirty` 为 `true` 时，记录的 `workflow_content_hash` 是*哪些字节*被执行的权威记录：每次编辑都会变化，因此脏文件的两次运行在来源证明上绝不冲突，即使 `workflow_git_sha` 相同。
- HEAD SHA 和原始内容摘要都不能区分同一文件以**不同 `--arg KEY=VALUE` 覆盖**调用的两次运行——两者按构造都对覆盖盲。因此检查点还记录 `workflow_resolved_hash`，即原始内容摘要与引擎解析配置快照组合后规范 JSON 的 `sha256:<hex>`（使用与配置变化失效相同的顺序无关映射：CLI 覆盖、profile 合并和通配符展开后构建；排除引擎注入键；敏感值存为摘要）。同一文件的两次覆盖驱动运行在此指纹上始终不同；它是用于运行间比较的身份标签——验证时重新推导需要完整调用上下文——而非已验证声明。
- `oxo-flow provenance verify` **重新检查原始内容摘要**：重新哈希检查点中命名的工作流文件，并与记录的 `workflow_content_hash` 比较。运行后编辑工作流会成为验证发现（退出 1；JSON `workflow_content_check.status = "changed"`）；记录路径上文件缺失或不可读（例如检查点迁移）会报告为 `unverifiable`，但不会使审计失败。Verify 会与工作流路径一起打印记录的 SHA、内容哈希和 dirty 标记（见[provenance](../commands/provenance.md)）；JSON 字段（`workflow_git_sha`、`workflow_content_hash`、`workflow_resolved_hash`、`workflow_content_check`、`workflow_git_dirty`）供程序使用。
- 版本随每个运行产物传递，闭合审计链：**运行日志**（`.oxo-flow/logs/oxo-flow.log`，每次运行轮转，见[run](../commands/run.md#run-logs)）在头部携带 SHA、内容哈希和 dirty 标记，**报告快照**在 JSON 中嵌入 `workflow_git_sha`，并在 HTML 来源证明部分显示。
- 实用建议：**运行前提交**；为里程碑打标签（`git tag v0.37.0`），使裸 SHA 在记录中具有人类可读别名。

## 支柱 2——模块：include 固定精确提交 {#pillar-2-modules-includes-pin-an-exact-commit}

由远程模块组合的工作流必须在上游演进时保持可复现。因此 `[[include]]` 在 `path` 之外接受 `repo` + `ref`（git 仓库 URL 加标签、分支或提交）。固定的 include 只克隆一次到 `~/.cache/oxo-flow/modules/<repo>@<ref>@<hash>`（`<hash>` 后缀是 repo+ref 对的 FNV-1a——仅扁平名称有歧义，例如 `https://a/b` 和 `https://a_b`）并复用——模块冻结在该 ref，直到工作流作者有意移动。include 语法和接口契约见[工作流格式](workflow-format.md#include-modular-workflow-composition)。

分支和标签固定会在每次激活时重新获取，因此仅工作流文件无法证明过去运行使用哪份模块内容。因此每个仓库 include 还会在解析时将**检出的已解析 HEAD SHA** 记录到检查点（`include_resolutions`）——每个 include 一条，在运行报告来源证明部分逐项显示。通过比较这些 SHA，可证明 run/resume 对（或任意两次运行）之间模块内容没有漂移。

## 支柱 3——生态：目录已版本化 {#pillar-3-ecosystem-the-catalog-is-versioned}

发布工作流以 repo + version 引用，绝不使用未固定的 “latest”。`oxo-flow info --json` 直接派生工作流 git 身份——`git_sha`（HEAD 提交）、`git_remote`（origin URL）和 `git_describe`（最近标签）——在 git 仓库外省略这些键。目录生成消费这些字段，记录每个发布工作流的仓库和版本，因此目录条目引用会解析到特定、可复现的产物。

## 与其他系统比较 {#comparison-with-other-systems}

| 系统 | 版本模型 |
|--------|-----------------|
| **oxo-flow** | git ref 是唯一真相来源：检查点中的来源 SHA、固定模块 include、版本化目录条目 |
| **Nextflow / nf-core** | DSL2 模块按每模块 git 标签发布；流水线固定模块版本以保持运行可复现 |
| **Snakemake** | 工作流以 git URL + 分支/标签寻址（snakedeploy）；目录固定显式版本 |

## 另请参阅 {#see-also}

- [Provenance](../commands/provenance.md)——对照记录版本验证结果
- [run](../commands/run.md)——检查点内容，包括 `workflow_git_sha`
- [工作流格式](workflow-format.md)——带 `repo`/`ref` 固定的 `[[include]]` 组合
