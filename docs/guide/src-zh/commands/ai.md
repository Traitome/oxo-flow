# `oxo-flow ai` {#oxo-flow-ai}

查看 AI 状态、执行自检、进行配置，并获取三层工作流解释。

```bash
oxo-flow ai                 # quick status: provider, model, endpoint, sessions
oxo-flow ai test            # full self-test (provider round-trip)
oxo-flow ai setup           # interactive provider configuration wizard
oxo-flow ai explain wf.oxoflow
```

## 自检退出语义（`ai test`） {#self-test-exit-semantics-ai-test}

`ai test` 运行三项检查——连通性（`OK`）、工作流生成（包含 `[workflow]` 与 `[[rules]]` 的 TOML），以及对一个两规则小工作流的清单审计——**仅当三项全部 PASS 时才以 0 退出**：

- 回复只有以 `PASS` 一词开头（例如 `PASS` 或 `PASS — ...`）且不携带未经否定的 FAIL 词族判定词时才算 **PASS**。`PASSED` 和 `This run did NOT PASS` 都**不**通过。
- FAIL 词族判定词——整词、大小写不敏感的 `fail`、`fails`、`failed` 或 `failure`（清单提示词要求以 `FAIL: <reason>` 作答）——即为失败：`FAIL: ...`、`FAILED: ...` 和 `Failure: ...` 都判为 FAIL。`_` 算作词字符，因此 `fail_safe` 这类标识符是单个词、绝不构成判定词；连字符分隔的 `fail-fast` 仍会被识别。同一分句内紧邻其前的否定（`PASS — no FAIL`、`no failed checks`）不计入。
- 其他任何回复都是 **WARN**——不算通过。任何 FAIL、WARN 或提供方错误都会让命令以非零退出并输出 `Self-test failed: N/3 passed, F failed, W warning(s).`；只有干净通过时才输出 `All 3 tests passed.`
- 提供方调用错误会打印脱敏后的原因（仅类别——不含端点 URL 或上游响应体）并以非零退出。

分析检查会发送一份 schema 清单（带非空 `name` 的 `[workflow]`、`[[rules]]`、每条规则的 `name`/`output`/`shell`、依赖声明，以及含 `threads`/`memory` 的 `[rules.resources]`），使模型有可审计的契约可依，而非凭空猜测。被审计的工作流包含两条规则，并同时用显式 `depends_on` 和匹配的 input/output 文件双向接线，使依赖项真正可验证；单规则工作流没有依赖可声明，清单对此有明确说明。

## 配置向导探测退出语义（`ai setup`） {#setup-probe-exit-semantics-ai-setup}

交互式 `ai setup` 向导在保存配置后会针对已保存的提供方执行一次连通性探测。探测失败时打印脱敏后的原因（仅类别——例如 `Failed (provider error (HTTP 502))`，绝不含端点 URL 或上游响应体）并**以非零退出**，与 `oxo-flow ai` 和 `oxo-flow ai test` 一致；配置在探测之前已保存。

## 选项 {#options}

| 选项 | 简写 | 说明 |
|---|---|---|
| `--step <RULE>` | — | 按名称解释单条规则（与 `explain` 一起使用） |
| `--level <LEVEL>` | — | 解释深度（与 `explain` 一起使用）：`beginner`（默认，解释术语）或 `expert`（参数级、侧重效率） |
| `--json` | — | 机器可读的 JSON 输出（与 `explain` 一起使用）：确定性骨架加模型撰写的说明字段 |

## 三层解释（`ai explain`） {#the-three-layer-explanation-ai-explain}

1. **概览**——用通俗语言说明工作流的用途。
2. **逐步详情**——说明每条规则的作用及步骤之间的连接。
3. **科学审查**——以规则文本为依据、由确定性证据支持的约束（与 `dry-run` 打印的预检规则相同），再加上模型撰写的说明。依据的生成过程是确定性的；模型只为机器推导出的事实撰写说明。

### 逐规则依据 {#per-rule-grounding}

每条规则都从**它自己**的名称、描述和 shell 获得依据——而不是工作流级别的领域列表。这样各步骤保持区分：在 WGS 种系工作流中，比对规则（`bwa_mem2_align`、`mark_duplicates`、`base_recalibration`）落在 `wgs-alignment`，变异检出/VQSR 规则落在 `variant-calling`，`annotate_variants` 落在 `variant-annotation`；自身领域在图中没有节点的规则（例如 `fastp_qc`，read-qc）保持无依据，而不是继承工作流的主导节点。工作流级领域只作为未命名任何领域的规则的最后兜底。

- 短缩写工具（`VEP`、`STAR`）要求匹配完整的 shell token，因此 `--native-pair-hmm-threads` 不再误匹配 `VEP`；更长的名称（`BWA-MEM`、`GATK HaplotypeCaller` 等）仍按子串匹配。工具表覆盖 GATK 最佳实践步骤（`GATK MarkDuplicates`、`GATK BaseRecalibrator`、`GATK ApplyBQSR`、`GATK CombineGVCFs`、`GATK GenotypeGVCFs`、`GATK VariantRecalibrator`、`GATK ApplyVQSR`）。
- 技能匹配按规则自身领域族过滤（含相关族分组，如 `read-qc`/`read-alignment`），因此 `base_recalibration` 不再附带临床 ACMG/ClinVar 技能，`combine_gvcfs` 不再附带 MAGMA。
- 图转换行仅为结构化条目（`← ...` 上游、`→ ...` 下游）——`Transitions:` 标题标签不再作为一行条目出现。
- 规则名按**精确**规范化节点 id/名称匹配，绝不做子串命中；工具提示会跨所有匹配到的工具打分：名为 `align`、执行 `bwa mem … | samtools sort` 的规则落在 `wgs-alignment`，`samtools mpileup … | bcftools call` 落在 `variant-calling`，而不是先遇到的工具。共享工具随测定语境解析：`MACS2` 在 ATAC-seq 中落在 `atacseq`（否则 `chipseq`），带 `--soloType` 或 `--soloFeatures` 的 `STAR` 落在 `starsolo`（否则 `rnaseq-alignment`）。
- 领域关键词按 token 匹配：`fastqc` 不再暗示 `read-alignment`，短缩写需要完整 token，STARsolo / 10x / cellranger 线索会追加 `single-cell`，`peak` 默认是 `chip-seq`（除非 ATAC 语境提升为 `atac-seq`），且工作流级领域会看到规则描述。
- 没有概览的流水线图节点渲染时不再出现悬空破折号（只留节点名和 id，没有尾部间隔符）。
- `--step RULE` 保留规则真实的执行顺序位置（`order` 字段不再从 1 重新开始）。

### 失败归档与脱敏提示 {#failure-archive-and-sanitized-notes}

提供方调用失败时，`ai explain` 仍降级到骨架并以 0 退出，但归档会话与 stderr 提示如实记录：

- 会话记录 `outcome: "Failed"`，附**脱敏**原因（仅类别，例如 `provider error (HTTP 500)`——绝不含端点 URL 或上游响应体）、工作流路径以及对话记录。成功会话归档完整对话——`[system, user, assistant]`，重试纠正轮次执行时为 `[system, user, assistant, user, assistant]`——角色严格交替。
- stderr 提示只写脱敏原因；JSON 重试失败时同样如此。
- 在 `--json` 模式下，无论成功、降级还是重试失败，stdout 都以 `{` 开头（无前导换行），可直接管道给 JSON 解析器。

## 降级模式 {#degraded-mode}

`ai explain` 不会因模型问题而硬失败：当提供方不可达、报错或被显式禁用时，它会输出**确定性依据骨架**（工作流标识、逐步顺序/说明/工具/输入/输出/资源，以及知识库依据），并在 stderr 上附加说明，且**以 0 退出**。骨架与模型本应接收的数据相同——这是可核验数据，不是幻觉——因此脚本在任何状态下都可以依赖该 JSON 契约。

- `OXO_FLOW_AI_PROVIDER=disabled` 显式禁用模型，并覆盖任何已保存的提供方配置：输出骨架，附带“disabled”说明，以 0 退出。
- 提供方调用失败（端点失效、配额不足、超时）也以相同方式降级，并在说明中给出脱敏原因。
- 格式错误的 JSON 回复会得到一次纠正重试：重试指令之前先把原回复作为 assistant 轮次回显，使严格要求角色交替的提供方（Anthropic）接受该请求。

## 内置知识的新鲜度 {#embedded-knowledge-freshness}

`oxo-flow ai` 在 **Knowledge freshness** 部分报告八个内置知识来源的新鲜度（Bioconda、bio.tools、商业工具、EDAM 本体、nf-core modules、流水线图、skillgraph 文档、bioSkills 库）：每个来源的记录数、生成日期、陈旧天数，以及来源是自动更新（`auto`）还是人工维护（`manual`）：

```text
Knowledge freshness (example output from the 2026-12-16 knowledge refresh):
  bioconda_tools (auto) 6911 records, generated 2026-12-16 (1 day)
  biotools_overlay (auto) 1952 records, generated 2026-12-16 (1 day)
  commercial_tools (auto) 25 records, generated 2026-12-16 (1 day)
  edam_terms (auto) 839 records, generated 2026-12-16 (1 day)
  nfcore_modules (auto) 2189 records, generated 2026-12-16 (1 day)
  pipeline_graph (auto) 543 records, generated 2026-12-16 (1 day)
  skillgraph_docs (auto) 77 records, generated 2026-12-16 (1 day)
  skills_index (auto) 562 records, generated 2026-12-16 (1 day)
```

- 自动更新来源超过 60 天即标记为 `STALE`——与发布流水线新鲜度门禁的阈值相同，因此发布的二进制文件绝不会内置超过 60 天的自动更新知识。
- `lookup_tool` 响应在新鲜度提示中携带相同的数据日期和记录数，便于智能体判断内置数据库的时效性。
- 更新频率、更新 GitHub Action 和门禁详情见 [AI CLI 参考](https://oxo-flow-docs.invalid/latest/reference/ai-cli/) 的“Embedded Knowledge Freshness”。

## 其他命令上的 `--ai` 标志 {#the-ai-flag-on-other-commands}

同一个标志，不同命令执行不同操作——具体语义由命令本身决定：

| 命令 | `--ai` 的作用 |
|---|---|
| `run --ai-recover` | AI 错误恢复：规则失败时，模型分析 stderr 并提出修复（注意：此处是 `--ai-recover`，不是 `--ai`） |
| `dry-run --ai` | 用通俗语言分析工作流（将科学预检结果传给模型） |
| `validate --ai` | 结构之外的语义验证——检查科学合理性 |
| `lint --ai` | 在确定性最佳实践规则之上进行语义 lint |
| `debug --ai` | 用通俗语言解释规则展开后的 shell 命令 |
| `report --ai` | AI 结果解读——总结执行结果、注意事项和后续步骤 |
| `template --ai` | 从自然语言描述生成工作流（可通过 `--from-url`/`--from-file` 参考资料提供依据） |
| `env create --ai` | 从自然语言描述生成 conda/pixi 环境规范 |

所有 AI 功能都通过已配置的提供方执行（见 `oxo-flow ai`）；确定性行为绝不依赖模型——AI 输出始终是附加说明或建议，绝不会静默地作出引擎决策。

## `template --ai` 如何生成工作流 {#how-template-ai-generates-a-workflow}

`template --ai` 运行与 Web 翻译和聊天界面相同的生成智能体——在 `oxo-flow-ai` 中使用同一个角色设定和同一个编排循环。步骤如下：

1. **确定目标位置**——`-o` 在任何内容发送给提供方之前解析，因此无效输出路径会立即失败。在交互式终端中，已存在的目标需要确认；非交互式会话除非传入 `--force`，否则拒绝覆盖，因此绝不会静默覆盖已审查的工作流，拒绝操作也无需付费。
2. **收集上下文**——通过经过 SSRF 筛查的抓取器获取 `--from-url` 引用；读取 `--from-file` 文件时使用有限预览。两者都会作为外部参考资料进入提示词。
3. **规划**——共享角色的系统提示词包含 `.oxoflow` 模式（单花括号模板、`[[rules]]` 数组、`depends_on`、锁定版本的 conda 包），并明确禁止模型常会误用的错误方言（`foreach`、`inputs = {...}` 映射、`[resources]` 部分）。匹配领域的 bioSkills 及已启用的 `[ai] skills` 会作为提示词部分注入。
4. **使用工具获取依据**——模型按需查询内置知识库：用 `lookup_tool` 查准确的 Bioconda 名称/版本，用 `lookup_skill`/`lookup_pipeline` 查领域流程和拓扑，用 `lookup_doc` 查每个技能的完整 SKILL.md 协议文档（必需工具、规范工作流、注意事项）。非只读工具（例如已启用工具技能中的 MCP 工具）运行前会在 stderr 上请求交互式批准；非交互式会话拒绝运行它们。
5. **依据引擎验证**——每个草稿都由核心引擎（`WorkflowConfig`）解析。失败时，错误会反馈给模型修正；循环次数由 `--ai-max-retries` 限制。
6. **交付**——经过验证的 TOML 以原子方式写入（临时文件、fsync、重命名覆盖目标），随后三个静态门禁（`validate` / `dry-run` / `lint`）可进行确认；AI 会话（token 用量、工具调用）归档到已解析 `.oxo-flow` 数据目录的 `ai_sessions/`——存在项目本地 `.oxo-flow/` 时使用它，否则使用 `~/.oxo-flow/`。

### 修正预算与失败行为 {#correction-budget-and-failure-behavior}

- `--ai-max-retries N` 设定编排器“工具调用 + 修正轮次”的合并预算。默认值取自 `[ai]` 配置；未设置时为 10。知识查询和修正共用该预算：探索较多的模型在起草前可能会花费 7–10 轮，而草稿一旦通过验证循环，循环会立即停止。该标志接受 0-100 整数，并在参数解析时拒绝超出范围的值。这是**生成侧**预算；`run`/`dry-run`/`resume` 上同名的恢复侧标志默认值为 1，限制的是失败调用后的恢复尝试次数（见 [`run`](run.md#options)）。如果预算的前一半连续消耗在助手回复仅为工具调用的轮次上（没有说明文字），编排器会提醒一次：在下一条工具结果中附带警告，要求模型整合已有发现并开始产出交付物。这一措施针对思考型后端；否则，它们的采样可能每轮只做查询，达到上限时却什么都没有写。
- `--ai-attempts N` 是**跨多次生成**的重新采样预算（best-of-N，可提前退出）：每次尝试都重新采样，由确定性门禁判定，只有先前尝试失败才需要为后续尝试付费。默认值为 1。
- 在因草稿失败而消耗任何模型轮次之前，机械错误会先在代码中修复（例如缺失 `[config]` 声明——[E005](../reference/glossary.md#diagnostic-codes)）；只有修复器无法处理的问题才交给模型。
- 如果已起草流水线后预算耗尽，命令会**降级交付而非丢弃**：从对话记录中提取生成的 TOML，写入时附带醒目的审查警告——已付费的产物绝不会静默丢失。降级交付绝不会写入结构损坏的 TOML。提取时从最新到最旧扫描对话记录中由 toml 围栏包围的草稿（修正轮次会不断累积，最后一个完整草稿就是模型的最终版本）；围栏候选只有在能解析为 TOML 且通过结构底线（一个 `[workflow]` 表，以及每条规则都带有 `shell`）时才被接受。模型通过开启新围栏修正、却没有关闭旧围栏时，修正不会被遮蔽：游离的围栏行会关闭悬空草稿并重新开启。如果不存在完整草稿，可解析但不完整的围栏片段会作为尽力而为的备用内容保留（仍在审查警告下交付）。如果完全没有闭合围栏（预算在代码块中途耗尽），从第一个 `[workflow]` 行开始的原始备用内容同样只接受可解析且通过底线的前缀——未终止草稿无法提取，不写产物，错误会解释原因。
- 提供方故障（认证、配额、网络）会快速失败并报告**脱敏**原因（仅归因类别，例如 `AI generation failed: provider error (HTTP 502)`——绝不含端点 URL 或上游响应体；完整详情仅留在 DEBUG 日志）。团队配置阶段的失败（`task contract failed: …`、`review failed: …`）使用同样的仅类别 WARN 措辞。唯一例外是瞬态传输故障：连接中断、传输中途重置、非 2xx 错误响应体被截断，或 502/503/504 等空响应体的瞬态网关状态。这类故障是健康会话中偶尔单次请求失败的典型抖动，会先以短退避重试两次，再上报错误——这与用户通常的重试行为一致。响应在 2xx 状态下到达但读取或解码失败属于终局性错误，绝不重试：提供方可能已经完成并计费，因此会将其作为已计费的无效响应（`InvalidResponse`，对 Web 备用链为终局）上报。超时不重试——超时有独立控制项（`OXO_FLOW_AI_TIMEOUT_SECS`），重试只会确定性再次超时；2xx 响应体超时仍保留超时分类。

### Scientist Team 配置（可选启用） {#scientist-team-profile-opt-in}

`--ai-team-profile full`（或 `[ai] team_profile = "full"`）在同一个生成智能体外再包装三个角色：在生成前将描述不足的请求标准化的**任务契约**、预先注入 Bioconda 候选、领域流程和流水线图转换的确定性 **Curator** 简报，以及**独立审查**——其阻断性发现恰好触发一次重新生成。Compact 仍为默认；实测质量/成本权衡见仓库中的 `eval/frontier/`（另见 [AI CLI 参考 → 生成团队配置](https://oxo-flow-docs.invalid/latest/reference/ai-cli/)）。

### 生成调优参数 {#generation-tuning-knobs}

| 变量 | 默认值 | 何时调整 |
|---|---|---|
| `OXO_FLOW_AI_MAX_TOKENS` | `16384`（Claude）/ 未设置（OpenAI 兼容接口） | 针对思考型后端校准（例如 Anthropic 兼容端点后的 DeepSeek 或 GLM）：推理块会占用此上限，旧的 4096 默认值会在产出任何 TOML 前耗尽。非思考模型保留 ≥3 倍余量（实测每次生成输出 1.9k–4.4k token）。较旧的第一方 `claude-3-*` 模型在服务端将 `max_tokens` 限制为 4096–8192——在真实 api.anthropic.com 上以它们为目标时调低此值。对于 OpenAI 兼容请求，只有显式设置此变量时才发送 `max_tokens` 字段（未设置即采用端点默认值）；`openai-responses` 后端遵循相同的仅显式契约，使用字段名 `max_output_tokens` |
| `OXO_FLOW_AI_CONTEXT_TOKENS` | 未设置 | 为代理较小的模型声明完整上下文窗口（例如 `131072`）：输出预算会被限制，使估算输入加输出适配窗口（1.5 倍安全系数、4096 token 余量，最低 1024）。Claude 始终适用；OpenAI 兼容请求仅在显式设置 `OXO_FLOW_AI_MAX_TOKENS` 时适用；未设置则禁用限制 |
| `OXO_FLOW_AI_TIMEOUT_SECS` | `300` | 在一次运维观察中，非思考生成耗时 12–20 秒，而单个思考轮次超过两分钟（某 Anthropic 兼容端点后的 GLM 单轮耗时 145 秒，会被旧的 120 秒默认值中途终止）。这是用于支撑默认值的单次提供方/主机观察，**并非基准测试**——较慢端点应调高此值，并同时调整 `OXO_FLOW_AI_MAX_TOKENS` |

Anthropic Messages 后端始终发送预算；OpenAI 兼容请求仅在显式设置 `OXO_FLOW_AI_MAX_TOKENS` 时发送（并按 `OXO_FLOW_AI_CONTEXT_TOKENS` 限制），`openai-responses` 后端按相同规则发送 `max_output_tokens`。Ollama 使用模型自身的输出预算，忽略这两个参数。

这些校准的质量证据（生成统一前后的门禁评分基准）位于仓库的 `eval/frontier/`。共享架构——CLI、翻译和聊天界面仅在提供方解析、工具策略和呈现方式上不同——见 [架构 → AI 子系统](https://oxo-flow-docs.invalid/latest/reference/architecture/#ai-subsystem)。

!!! info "中文翻译说明"
    本页由 coding agent 直接依据英文原文逐页翻译；命令、代码、路径和诊断标识符保持不变。如语义存在疑问，请以英文原文为准；欢迎提交术语或译文修正。

    [阅读英文原文](https://oxo-flow-docs.invalid/latest/commands/ai/)
