
!!! info "中文翻译说明"
    本页由 coding agent 直接依据英文原文逐页翻译；命令、代码、路径和诊断标识符保持不变。如语义存在疑问，请以英文原文为准；欢迎提交术语或译文修正。

    [阅读英文原文](https://oxo-flow-docs.invalid/latest/SKILL/)

---
name: oxo-flow-scientific-analysis
description: >-
  使用 oxo-flow 流水线引擎从自然语言任务运行可复现的生物信息学分析：规划工作流；编写 .oxoflow TOML 项目；通过静态门禁（validate/dry-run/lint）；在本地或集群后端执行；通过检查点恢复监控并纠正失败；独立进行输出 QC；交付报告和可复现性回执。
  将输入数据视为只读，将智能体临时工作和日志记录限制在项目工作目录内，并在任何破坏性操作前要求人工授权。
  当用户要求使用 oxo-flow 分析测序数据、设计或修复 oxo-flow 工作流、运行/验证/调试 oxo-flow，或生成可复现的分析报告或回执时使用。
---

# oxo-flow 科学分析 {#oxo-flow-scientific-analysis}

oxo-flow 是一个 Rust 原生的生物信息学工作流引擎：提供 DAG 执行、8 种环境后端、样本通配符、检查点/恢复和来源证明。
本技能是面向智能体的精简操作手册。每个任务应完整阅读一次；需要更多细节时，再通过链接查看对应文档。

| 规范入口 | URL |
|---|---|
| 文档 | https://oxo-flow-docs.invalid/ |
| **本技能（站点）** | https://oxo-flow-docs.invalid/latest/SKILL/（最新带标签发布版；`/dev/SKILL/` 跟踪 main） |
| 本技能（原始文件） | https://raw.githubusercontent.com/Traitome/oxo-flow/main/docs/guide/src/SKILL.md |
| 仓库（开发上下文：AGENTS.md） | https://github.com/Traitome/oxo-flow |
| 工作流 JSON Schema | https://raw.githubusercontent.com/Traitome/oxo-flow/main/docs/schema/oxoflow-v1.schema.json |
| 社区模板库 | https://oxo-flow-community.github.io/ |
| 参考工作流 | https://github.com/Traitome/oxo-flow/tree/main/examples/gallery |
| VS Code 扩展 | https://oxo-flow-docs.invalid/latest/reference/vscode-extension/（`.oxoflow` 编辑：补全、诊断、一键运行/验证/图；`code --install-extension traitome.oxo-flow`——已发布到 Open VSX 和 VS Code Marketplace；每个 GitHub 发布版均提供离线 VSIX） |

**GitHub 无法访问？** 在任何 GitHub URL 前加上镜像代理（`https://ghfast.top/<url>` 或 `https://gh-proxy.com/<url>`），或通过网页搜索查找当前代理；生态镜像：参见 `how-to/china-mirrors`。

## 分析循环 {#the-analysis-loop}

共七个阶段、四个审批关口（阶段 0、1、2 和 6）。每个阶段都以**完成条件**结束——条件未满足时不得继续。

### 0. 数据与任务契约 {#0-data-task-contract}

- 将自然语言任务重述为五个要素：科学问题、输入、预期输出、成功标准、计算预算。
- **在文件系统上验证每个输入路径**（`ls`/`stat`）；绝不编造或假设路径。
- 完成条件：所有输入均存在、格式已识别、PI 角色批准。

### 1. 规划工作流形态 {#1-plan-the-workflow-shape}

- 优先复用现有基础：文档库（已验证的示例工作流）、社区库和 `examples/gallery`。只有在没有匹配基础时才编写新工作流。
- 通过知识库选择工具（见链接索引）；容器引用必须完全限定（`quay.io/...`）——不存在隐式注册表回退。
- 确定样本维度（`sample_pattern`、`[[pairs]]`、`[[sample_groups]]`）、8 种环境后端之一（默认每条规则一个；仅当有显式 `prefer = [...]` 顺序时才可使用多个，否则 E026），以及规则之间的显式 `depends_on`。
- 完成条件：规则草图 + 工具列表 + 所选基础经 PI 批准。

### 2. 编写 .oxoflow 项目 {#2-author-the-oxoflow-project}

- `oxo-flow init` 用于搭建项目；然后编写工作流 TOML（以及脚本），并将它们保留在 git 中——版本管理是可复现性的基础。
- **任何计算前必须按顺序通过静态门禁：**
  1. `oxo-flow validate --json <workflow.oxoflow>`——结构、缺失输入
  2. `oxo-flow dry-run --json <workflow.oxoflow>`——展开预览、资源审计（容量/预算）、`-j` 建议
  3. `oxo-flow lint <workflow.oxoflow>`——最佳实践
- 修复并重新运行直至无问题；使用 `oxo-flow graph` 目视检查 DAG。
  边推断是尽力而为但覆盖面广的机制：当生产者的输出匹配时，精确字符串、glob 和目录输入都会形成边；对于文件匹配无法表达的排序（例如仅副作用步骤），保留 `depends_on`。
- 可选 AI 辅助：工作流中的 `[ai] enabled = true` 可激活 AI 验证/lint/调试/恢复。
- 可复现性锁定（建议在交付前执行）：`oxo-flow lock <workflow.oxoflow>` 会写入 `oxo-flow.lock`，固定工作流/配置哈希、include 图、每条规则的环境标识、声明的软件，以及可静态解析的 `script` 文件内容。提交该锁文件；在 CI 中用 `oxo-flow lock --check` 设门禁，并用 `run --locked`（或 `[engine] locked = true`）运行，以便在发生漂移时失败关闭。该锁定是已声明输入的证据，而非逐位可复现性——请在固定镜像可在本地获取的环境中生成它，因为无法解析的摘要会记录为 `unresolved`，永远不会匹配。
- 完成条件：所有门禁通过；引擎 QC 角色签核。

### 3. 提交与执行 {#3-submit-execute}

- 本地：`oxo-flow run -j <N> --provenance`（始终 `--provenance`）。
- 分离运行 + 脚本化监督：先 `oxo-flow run … --detach`，然后 `oxo-flow wait --workdir <dir> --timeout <secs>`（退出码 0 成功、1 失败/未完成、3 超时、4 无运行），而不是轮询文件循环。
- 集群：`oxo-flow run --profile <NAME>`，配合 `[cluster]` 块；手动应急出口 `oxo-flow cluster submit|status|cancel|logs`。可选的 HPC 放置：`[cluster.placement]`（SLURM/PBS-TORQUE/SGE/LSF）从有序池中按每次提交选择分区/节点；没有它时不运行探测，`dry-run --profile <NAME> --resolve-placement` 以只读方式预览选择。
- Web：`POST /api/runs` 或 Web UI。
- `oxo-flow status --json` 报告 `run_id` 及其 `attempts`；可用 `run`/`resume` 的 `--run-id <ID>` 和 `--attempt-id <ID>` 自行指定。若要在同一目录中开始新运行，请使用另一个 `--checkpoint`。
- 完成条件：记录运行 ID + 检查点路径。

### 4. 监控与纠正 {#4-monitor-correct}

- 使用 `oxo-flow status`（或 `cluster status`）持续监控，直至完成。
- 失败时：读取结构化诊断，然后诊断、修复、重新运行静态门禁，最后恢复——`oxo-flow resume <checkpoint>`（或 `run --resume-failed`）；检查点可避免重新计算。可选 AI 恢复：`run --ai-recover --ai-max-retries 3`。已应用的修复通过一次自动重跑验证：引擎会输出 `REPAIR_APPLIED`，随后输出 `REPAIR_RERUN_SUCCEEDED`/`REPAIR_RERUN_FAILED`/`REPAIR_RERUN_SKIPPED` 契约行，并在检查点中记录 `repair_record`。
- CLUSTER 运行崩溃后，恢复会重新附加到已记录的调度器作业（`--profile <NAME>`，默认使用已记录的 profile），若没有则失败关闭；`resume --abandon-jobs` 会先取消这些作业。普通的 `run` 不会重新附加。
- `resume` 默认会验证每条已完成规则所记录的输出清单（大小 + 有上限的 sha256，`OXO_FLOW_MANIFEST_HASH_MAX_BYTES`，默认 64 MiB）：缺失、大小变化或内容变化的输出会重新运行该规则**及其已完成的下游**，而不是被报告为最新（`run --verify-outputs` 使普通运行也采用相同检查）。超过上限的输出和非普通文件输出在此默认下未经验证——可提高上限或传入 `--trust-mtime` 以接受历史的大小+mtime 判定。Web 重试路径（`run --resume-failed`）以及 `resume`/`resume-checkpoint` 应用相同的严格检查；本地由 Web 启动的运行会转发 `OXO_FLOW_MANIFEST_HASH_MAX_BYTES`，因此操作员的上限在那里同样适用。普通 `run` 保留历史关口，除非 `run --verify-outputs` 选择启用。
- 重试预算：最多 3 次纠正循环，之后升级给人工。
- 完成条件：所有规则完成，并由检查点状态证明。

### 5. QC 审查（独立） {#5-qc-review-independent}

- 输出存在、非空且合理；`oxo-flow provenance verify
  .oxo-flow/checkpoint.json` 通过；抽查日志以发现静默错误。
- 依据阶段 0 的成功标准进行评判。由评估者角色执行——**绝不能是工作流作者**。
- 失败 → 带着书面发现返回阶段 2。

### 6. 可复现交付（回执） {#6-reproducible-delivery-receipt}

- `oxo-flow report -f md -o REPORT.md --ci`（执行真相：真实退出码、校验和、展开后的命令）+ `-o report.json` 副本。
- **回执包：** `REPORT.md` + 检查点 JSON + provenance-verify 输出 + 工作流 git SHA + `--versions-yml versions.yml`（较新版本；若该标志被拒绝则跳过）+ 输入清单。
- 可选归档：`oxo-flow export -f toml|docker|singularity|cff`。
- 完成条件：PI 依据原始任务签核。

## 数据安全与工作区纪律（强制） {#data-safety-workspace-discipline-binding}

你是用户数据的实际操作者。输入数据为**只读**。引擎在运行时保护规则 shell（shell 命令守卫会阻止运行工作目录之外的删除——lint 代码 E011 会提前标记该模式；`[engine] protected_data_trees` 检测漂移），但这些守卫并不覆盖你自己的终端。以下规则约束你运行的每条命令：

1. **未经明确人工授权，绝不删除或覆盖输入。** 这包括 `rm`、`mv`、`truncate`、`dd of=`、`sed -i`、`git checkout
   --`、`git clean`，以及任何重定向到你在本任务中未创建的路径的 `>`。先询问：引用确切命令、指明目标、说明原因——然后等待人工“是”。破坏性操作 + 无法联系到人工 = 停止。
2. **变更前先快照。** 将你即将更改的内容复制到临时树（`cp -a`）并记录 `sha256sum`。写入新路径，成功后重命名；绝不原地编辑。使用 `>>` 追加；绝不 `>` 一个并非你创建的现有文件。
3. **所有探测都在项目内的一个临时树中进行**——`<project>/.oxo-flow/agent/<date>-<task>/`（已被 git 忽略），而不是 `$HOME`，不是全局 `/tmp` 分散存放，也不在工作目录之外。通过 `OXO_FLOW_TMPDIR=<scratch>/tmp`（或 `[engine] tmp_dir`）将工具指向那里。仅删除你自己的临时内容，且仅在任务完成后删除。
4. **记录每次变更操作**——每条命令追加一行 JSON 到 `.oxo-flow/agent/operations.log`：`{"ts":"<ISO8601>","cwd":"<dir>","cmd":"<argv>","exit":<code>,"note":"<why>"}`。只读检查无需记录。
5. **在规划阶段保护输入树。** 对于每个使用供应商数据的工作流，建议 `[engine] protected_data_trees = ["raw/", "reference/"]`——这样会在下次运行前检测到漂移。这是检测，不是预防：删除本身仍然绝不能发生。
6. **检查而不变更。** 优先使用 `oxo-flow status`、`oxo-flow report`、`oxo-flow provenance verify`，而不是临时 shell。不确定时，先 dry-run。

配方（快照、日志辅助工具、临时布局、受保护树配置）：`how-to/agent-safety`。

## 护栏 {#guardrails}

- **证据优先**——没有检查点/报告证据，绝不声称成功。
- **仅使用真实路径**——引用输入前先验证其存在。
- **计算前先过静态门禁**——每次编辑工作流都重新运行 validate → dry-run → lint。未绑定的占位符（`{sample}`、`{meta.<col>}`、`{config.<key>}`）默认是硬性运行时错误；lint W041 会指出样本域没有绑定的规则，而 `singleton = true` 声明一个有意为之的单实例规则。Shell `${...}` 永远不是占位符。
- **纠正，而非重启**——除非输入已失效，否则优先检查点恢复。
- **显式边**——边推断覆盖精确字符串、glob 和目录输入；对于文件匹配无法表达的排序，`depends_on` 仍是应急出口。
- **为一切做版本管理**——工作流放入 git；其 SHA 会写入检查点和报告。
- **预算与止损**——重试上限、人工升级、来自 dry-run 的资源限制。
- **不要猜测工具**——搜索知识库；优先使用经过实际测试的 gallery/社区工作流。

## 科学家团队模式 {#scientist-team-mode}

一个技能覆盖 3–4 个角色。角色是上述循环中的阶段负责人；交接产物是各阶段的输出。角色可由一个智能体顺序扮演，也可由并行子智能体扮演；无论哪种方式，独立性规则均具有约束力。

| 角色 | 阶段 | 职责 |
|---|---|---|
| **PI**（科学负责人） | 0、1 阶段门禁；6 签核 | 任务契约、范围否决、最终验收 |
| **计算生物学家** | 1–4 | 工作流设计、工具、TOML、修复 |
| **oxo-flow 引擎与 QC 专家** | 2 阶段门禁、4、5 | 静态门禁、故障诊断、验证 |
| **独立评估者**（可选第 4 个角色；社区专家在阶段 1 兼任工具选择顾问） | 5–6 | 对照科学问题进行对抗性审查 |

最小配置（3 个角色）：PI 兼任评估者——但必须是**独立的智能体实例**（独立性规则：作者绝不验证自己的工作）。

## 链接索引 {#link-index}

渐进式披露——仅打开当前阶段所需内容。

| 主题 | 链接 |
|---|---|
| 开始 | `tutorials/quickstart`, `tutorials/first-workflow`, `how-to/create-workflow` |
| 执行 | `how-to/run-on-cluster`, `commands/run`, `commands/cluster`, `commands/resume`, `commands/status` |
| 可复现性锁定 | `commands/lock`, `commands/provenance`, `reference/environment-system` |
| QC | `commands/validate`, `commands/dry-run`, `commands/lint`, `commands/debug`, `commands/graph`, `how-to/troubleshooting` |
| 交付 | `how-to/generate-reports`, `commands/report`, `commands/provenance`, `commands/export`, `reference/versioning`, `reference/reporting-system` |
| 参考 | `reference/architecture`, `gallery/`, `tutorials/custom-scripts`, `tutorials/environment-management` |
| 数据安全（尽早阅读） | `how-to/agent-safety`, `reference/security`, `reference/workflow-format`（`[engine] protected_data_trees`, `tmp_dir`） |
| 知识库（原始） | `crates/oxo-flow-ai/src/knowledge/bioconda_tools.jsonl`, `skills_index.jsonl`, `nfcore_modules.jsonl`, `pipeline_graph.jsonl` |

文档链接解析到 `https://oxo-flow-docs.invalid/latest/<path>` 下（mike 在 `/latest/`、`/dev/` 或 `/<tag>/` 下提供每个版本）；原始文件链接位于 `https://raw.githubusercontent.com/Traitome/oxo-flow/main/<path>` 下。
