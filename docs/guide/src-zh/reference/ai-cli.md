# AI 驱动的 CLI {#ai-powered-cli}

!!! info "中文翻译说明"
    本页由 coding agent 直接依据英文原文逐页翻译；命令、代码、路径和诊断标识符保持不变。如语义存在疑问，请以英文原文为准；欢迎提交术语或译文修正。

    [阅读英文原文](https://oxo-flow-docs.invalid/latest/reference/ai-cli/)

oxo-flow 可使用 AI（DeepSeek、Claude、OpenAI Chat Completions、OpenAI Responses 或 Ollama）帮助创建、验证和修复生信工作流。AI 是**可选的**——除非显式启用，否则不运行 AI 代码。

> **设计原则**：增加一行配置，AI 在所有适用命令上自动激活。

---

## 快速开始 {#quick-start}

### 1. 配置 AI 提供方 {#1-configure-your-ai-provider}

oxo-flow 支持任何提供 OpenAI 兼容或 Anthropic 兼容 API 的 AI 提供方。
线格式协议取决于提供方类型：**Chat Completions**（`openai`，也用于 DeepSeek、Groq、Azure、Together）POST 到 `/chat/completions`；**Responses API**（`openai-responses`）POST 到 `/responses`；**Claude Messages**（`claude`）即 Anthropic Messages API，包括 Anthropic 兼容的第三方端点。
通过环境变量设置提供方和 API 密钥：

```bash
# DeepSeek (OpenAI-compatible)
export OXO_FLOW_AI_PROVIDER=deepseek
export DEEPSEEK_API_KEY="sk-<YOUR-KEY>"

# Claude (Anthropic)
export OXO_FLOW_AI_PROVIDER=claude
export ANTHROPIC_AUTH_TOKEN="sk-ant-<YOUR-KEY>"

# OpenAI
export OXO_FLOW_AI_PROVIDER=openai
export OPENAI_API_KEY="sk-<YOUR-KEY>"

# OpenAI Responses API (POST /responses)
export OXO_FLOW_AI_PROVIDER=openai-responses
export OPENAI_API_KEY="sk-<YOUR-KEY>"

# Any OpenAI-compatible service (Groq, Together, Azure, Fireworks, etc.)
export OXO_FLOW_AI_PROVIDER=openai
export OPENAI_BASE_URL="https://api.groq.com/openai/v1"
export OPENAI_API_KEY="gsk_<YOUR-KEY>"
export OPENAI_MODEL="llama-3.1-70b"

# Any Anthropic-compatible service
export OXO_FLOW_AI_PROVIDER=claude
export ANTHROPIC_BASE_URL="https://your-custom-endpoint"
export ANTHROPIC_AUTH_TOKEN="<YOUR-KEY>"

# Local Ollama (no API key needed)
export OXO_FLOW_AI_PROVIDER=ollama
export OXO_FLOW_AI_API_URL="http://localhost:11434"
export OXO_FLOW_AI_MODEL="llama3"

# Zero-config: if OXO_FLOW_AI_PROVIDER is unset and you already export
# ANTHROPIC_AUTH_TOKEN + ANTHROPIC_BASE_URL (gateway) or OPENAI_API_KEY
# (openai-compatible), oxo-flow auto-detects the provider — no extra
# variables needed. See "Environment Variables" below for the exact rules.
```

`openai` 与 `openai-responses` 是共享 `OPENAI_*` 环境变量家族（`OPENAI_API_KEY`、`OPENAI_BASE_URL`、`OPENAI_MODEL`）的两种不同提供方类型，但线格式协议不同：`openai` 是 Chat Completions，`openai-responses` 是 Responses API。端点规范化绝不会把一种协议改写为另一种——`openai` 拒绝以 `/responses` 结尾的 URL 并给出指向 `openai-responses` 的错误，`openai-responses` 拒绝以 `/chat/completions` 结尾的 URL——且 `openai-responses` 仅显式选择（绝不自动检测）。

首次使用后配置持久化到 `~/.oxo-flow/ai_config.json`（设置 `OXO_FLOW_AI_CONFIG` 时使用其指定文件）。

### 2. 在工作流中启用 AI {#2-enable-ai-in-your-workflow}

在 `.oxoflow` 文件中添加一个段：

```toml
[ai]
enabled = true
```

完成。现在**所有**支持 AI 的命令无需额外标志即可自动激活：

```bash
oxo-flow dry-run workflow.oxoflow     # AI analysis runs automatically
oxo-flow validate workflow.oxoflow   # AI semantic validation
oxo-flow run workflow.oxoflow        # AI error recovery on failure
```

### 3. 生成新工作流 {#3-generate-a-new-workflow}

```bash
oxo-flow template "RNA-seq analysis with STAR alignment and featureCounts quantification" --ai
```

### 4. 使用 CLI 标志覆盖 {#4-override-with-cli-flags}

```bash
# Force AI on (even without [ai] section)
oxo-flow dry-run workflow.oxoflow --ai

# Force AI off (even with [ai] section)
# (just don't pass --ai — AI is only auto-detected, never forced)
```

### 5. 审阅并运行 {#5-review-and-run}

```bash
# Review the generated workflow
cat rnaseq_analysis_with.oxoflow

# Validate it
oxo-flow validate rnaseq_analysis_with.oxoflow

# Run it
oxo-flow run rnaseq_analysis_with.oxoflow
```

---

## template 命令参考 {#template-command-reference}

### 基本生成 {#basic-generation}

```bash
oxo-flow template "<description>" --ai
```

**示例：**

```bash
oxo-flow template "DNA variant calling with BWA and GATK" --ai
oxo-flow template "ChIP-seq peak calling with MACS2" --ai
oxo-flow template "metagenomics taxonomic classification with Kraken2" --ai
```

### 提供参考资料 {#with-reference-materials}

使用 `--from-url` 或 `--from-file` 提供协议文档或示例工作流：

```bash
# From a URL (protocol, documentation, paper methods)
oxo-flow template "scRNA-seq analysis" --ai \
    --from-url https://satijalab.org/seurat/articles/pbmc3k_tutorial.html

# From a local file
oxo-flow template "custom QC pipeline" --ai \
    --from-file my-protocol.md \
    --from-file data/example_output.txt

# Both URL and file
oxo-flow template "exome analysis" --ai \
    --from-url https://gatk.broadinstitute.org/ \
    --from-file data/cohort_info.csv
```

### 设置输出路径 {#set-output-path}

```bash
oxo-flow template "RNA-seq" --ai -o my-pipeline.oxoflow
```

现有目标绝不会被静默覆盖——生成的工作流可能是经审阅并手工编辑的产物：

- 交互终端：生成任何内容前 y/N 确认；
- 非交互会话（CI、脚本）：除非传 `--force`，否则拒绝；
- `--force` 是明确同意，并跳过提示。

守卫在任何付费生成前运行，因此拒绝不产生费用，旧文件逐字节保持不变。接受的写入经过引擎级暂存写入助手（同目录临时文件、fsync、原子 rename、父目录 fsync）：崩溃或写失败不会截断旧工作流；符号链接目标作为目录项替换，而非穿透写入。

### 控制 AI 行为 {#control-ai-behavior}

```bash
# Limit correction rounds
oxo-flow template "RNA-seq" --ai --ai-max-retries 5

# Fresh-draw attempts (best-of-N with early exit): attempt 2..N is only paid
# when earlier attempts fail — the deterministic gates decide
oxo-flow template "RNA-seq" --ai --ai-attempts 2

# Opt into the Scientist Team roles (contract + Curator + review)
oxo-flow template "RNA-seq" --ai --ai-team-profile full
```

---

## 工作流解释（`ai explain`） {#workflow-explanation-ai-explain}

用平实语言解释工作流——适合阅读继承流水线的新人和评估流水线的专家。三层：

1. **概览**——工作流做什么、检测领域、入口和最终规则。
2. **逐步说明**——每个规则的工具、目的、输入/输出和资源。
3. **科学审阅**——确定性、有证据的发现（如 GATK 最佳实践）用平实语言解释。

```bash
oxo-flow ai explain workflow.oxoflow              # beginner-level prose (default)
oxo-flow ai explain workflow.oxoflow --step bwa_mem2_align   # focus one rule
oxo-flow ai explain workflow.oxoflow --level expert          # parameter-level, efficiency-focused
oxo-flow ai explain workflow.oxoflow --json       # machine-readable output
```

`ai explain` 补充 `dry-run`：**dry-run 展示机制**（将执行什么），**explain 展示原理**（每步为何存在）。解释中的每个事实均由工作流定义和内嵌知识库（工具表、bioSkills、流水线图、科学预检）确定性计算。模型文字仅供参考，可能遗漏或误述；确定性骨架和发现具有权威性。确定性发现始终单独打印（stderr，或 `--json` 的 `review` 数组），使用方不得把模型文字当作证据界面。

`--json` 输出确定性骨架（规则元数据、I/O、资源、匹配知识、发现），模型文字置于专用字段——适合文档生成器。`--level` 默认 `beginner`，因为无法从工作流推断受众；专家主动选择。

### 逐规则依据 {#per-rule-grounding}

确定性依据按**每条规则自身**的名称、描述和 shell 计算（issue #1698），而非使用一个工作流级的领域列表：

- **优先使用规则级领域。** 在 WGS 种系 gallery 工作流中，比对阶段规则（`bwa_mem2_align`、`mark_duplicates`、`base_recalibration`）落在 `wgs-alignment`，变异检出/VQSR 规则落在 `variant-calling`，`annotate_variants` 落在 `variant-annotation`。自身领域在图中没有节点的规则（`fastp_qc`，read-qc）保持无依据，而不是继承工作流的主导节点；工作流级领域只作为未命名任何领域的规则的最后兜底。
- **精确规则名匹配、带分工具提示与测定语境。** 规则名只按规范化后的节点 id/名称精确匹配来建立依据（`variant_calling` = `Variant Calling` = `variant-calling`），绝不按子串命中：名为 `align`、执行 `bwa mem … | samtools sort` 的规则通过 BWA-MEM 提示落在 `wgs-alignment`，而不是碰巧匹配到 `rnaseq-alignment`。工具提示会跨**所有**匹配到的工具打分，而非先到先得，因此 `samtools mpileup … | bcftools call` 落在 `variant-calling`（专用工具权重高于通用的 `samtools` 提示）；共享工具按测定语境解析：`MACS2` 在规则或工作流提及 ATAC（`atac.bam`、"ATAC-seq"）时落在 `atacseq`，否则落在 `chipseq`；`STAR` 带 `--soloType`/`--soloFeatures`（或单细胞措辞）时落在 `starsolo`，否则落在 `rnaseq-alignment`（issue #1731）。
- **按 token 匹配的领域关键词。** bioSkills 领域匹配使用整词和词干，而不是原始子串：`fastqc` 不再触发 `fastq` 比对线索（仅含 fastp + fastqc 的 QC 工作流是 `read-qc`，不是 `read-alignment`），短缩写（`deg`、`star`、`cnv`、`wes`、`trim`、`qc`）需要完整 token，STARsolo 标志与 10x/cellranger/droplet 线索会追加 `single-cell`，`peak` 默认是 `chip-seq`（除非 ATAC 语境提升为 `atac-seq`），且工作流意图同时包含规则描述，不只是名称和 shell（issue #1732）。
- **短缩写按整 token 匹配。** 规范化长度不超过四个字符的工具名（`VEP`、`STAR` 等）要求匹配完整的 shell token，因此 `--native-pair-hmm-threads` 不再误匹配 `VEP`；更长的名称（`BWA-MEM`、`GATK HaplotypeCaller` 等）仍按子串匹配。内置工具表包含 GATK 最佳实践步骤（`GATK MarkDuplicates`、`GATK BaseRecalibrator`、`GATK ApplyBQSR`、`GATK CombineGVCFs`、`GATK GenotypeGVCFs`、`GATK VariantRecalibrator`、`GATK ApplyVQSR`）。
- **按领域过滤技能匹配。** 规则的技能限定在其自身领域族（含相关族分组，如 `read-qc`/`read-alignment`），因此 `base_recalibration` 不再附带临床 ACMG/ClinVar 技能，`combine_gvcfs` 不再附带 MAGMA；`annotate_variants` 保留 VEP 注释技能并排除 CNV 注释。
- **结构化转换行。** 图转换为纯行条目（上游 `← {name} ({from}) via [...]`、下游 `→ ...`）；`Transitions:` 标签不再作为一行条目输出。
- **`--step` 保留真实顺序。** `order` 字段是规则在完整工作流中的执行顺序位置（不从 1 重新开始）。

### 降级模式（无模型） {#degraded-mode-no-model}

`ai explain` 与其他 AI 任务界面解析相同提供方/模型链（包括工作流 `[ai]` 段）。模型层不可用——提供方错误、配额限制、端点失效或显式禁用——时，以确定性骨架退出 0：

- `OXO_FLOW_AI_PROVIDER=disabled` 覆盖任何已保存提供方，并在加载保存配置后固定——`~/.oxo-flow/ai_config.json` 不能重新启用 AI。骨架在 stderr 附带 `AI_DISABLED_BY_ENV` 结构化说明；AI 调用以 `AI_NOT_CONFIGURED` 失败，不联系提供方。
- 其他未解析提供方在说明中打印结构化降级原因（`AI_CREDENTIAL_MISSING`、`AI_PROVIDER_INVALID`、`AI_NOT_CONFIGURED`），骨架始终说明为何缺少模型文字。
- 提供方调用失败以相同方式降级，说明中汇总**脱敏**原因（`e.attribution_reason()`——形如 `provider error (HTTP 500)` 的类别，绝不含端点 URL 或上游响应体）；仍完整输出骨架及知识库依据（bioSkills、工具表、流水线图），`--json` 使用方仍获得 JSON 契约（文字字段为空）。
- 格式错误的 `--json` 回复会得到一次纠正重试。在重试指令之前先把模型回复作为 `assistant` 轮次回显（空回复则折叠进当前 user 轮次），使 Anthropic 等严格要求角色交替的提供方接受请求而不是返回 HTTP 400（issue #1696）。Anthropic 线格式转换器还会合并连续同角色轮次并丢弃空文本轮次作为线级守卫。
- 会话归档记录真实结果：`outcome: "Failed"`、脱敏错误、工作流路径以及对话记录（issue #1697）。成功运行归档**完整交换的对话记录**，角色严格交替 `system → user → assistant`——包含纠正轮次后被接受的 retry 回复（issue #1736）。重试失败则没有可接受的回复，其对话记录以纠正 user 轮次结束。
- 在 `--json` 模式下，无论成功、降级骨架还是重试失败，stdout 都以 `{` 开头，使用方可直接解析。

```json
{
  "workflow_name": "wgs-germline-calling",
  "level": "beginner",
  "domains": ["read-alignment", "variant-calling"],
  "steps": [
    {
      "order": 1,
      "name": "fastp_qc",
      "depends_on": [],
      "inputs": ["raw/{sample}_R1.fastq.gz"],
      "outputs": ["trimmed/{sample}_R1.fq.gz"],
      "threads": 4,
      "tools": ["fastp"],
      "explanation": "Trims adapters and low-quality bases..."
    }
  ],
  "review": [
    {
      "code": "SCI-VQSR-COHORT",
      "rule": "vqsr_snps",
      "message": "VariantRecalibrator trains on the cohort, but only 3 samples are in this run...",
      "suggestion": "stop the pilot before VQSR (-t <rule>) or use hard filtering..."
    }
  ],
  "provenance": {"model": "deepseek-v4-pro", "bio_skills": 562, "pipeline_graph_nodes": 78}
}
```

---

## 提供方失败处理 {#provider-failure-handling}

提供方层对常见模型失败分类；工具参数处理端到端 fail-closed：

- **畸形工具调用参数 fail-closed**：模型截断或破坏参数 JSON 时，解析器原样传递负载，编排器在任何工具运行前拒绝调用；模型收到含解析错误和重发指令的工具结果消息。参数绝不会在调用者不知情时“修复”为 `{}`。线格式回显（Anthropic `tool_use.input`、Ollama `arguments`）保留协议有效的对象回退，但此类调用不能再执行。
- **上下文溢出分类并恢复**：带上下文窗口标记的 HTTP 400/413 映射为 `ContextOverflow`；压缩转录（保留系统 + 最近轮次，中间轮次替换为标记）并重试**一次**。第二次溢出返回可读指导，不再浪费配额。
- **工具结果有界**：进入转录的每个工具结果上限 16 KiB，以 UTF-8 安全的头+尾截断标记，防止长查找静默撑爆上下文。
- **测试离线重放**：scripted 提供方通过真实代码路径重放序列化 completion（工具调用、错误、延迟），CI 无需 API 密钥覆盖多轮工具调用和错误恢复。
- **Ollama 工具调用被解析而非丢弃**：后端呈现模型 `tool_calls`（按位置合成 id，接受对象或字符串参数），将 `prompt_eval_count`/`eval_count` 映射为 token 用量，并以原生请求形状回显助手工具调用和 `tool` 角色结果。支持仍因模型/守护进程版本而异，因此 Ollama 配非空工具注册表的编排运行会记录一次性警告。

### OpenAI Responses API 提供方（`openai-responses`） {#openai-responses-api-provider-openai-responses}

`openai-responses` 提供方在与其他后端相同的 `AiProvider` 接口后实现 OpenAI Responses 线格式协议
（`POST <base>/responses`），因此 `ai`、`ai test`、`ai setup`、`template --ai` 以及 Web
AI 界面都接受它：

- **请求映射**：`model`；系统消息成为顶层 `instructions` 字段；用户/助手轮次成为 `input`
  项（字符串、每个先前助手工具调用对应一个 `function_call` 项、每个工具结果对应一个
  `function_call_output` 项）；工具定义是扁平的 `{type: "function", name, description, parameters}`
  对象，存在工具时带 `tool_choice: "auto"`；`max_output_tokens` 遵循与聊天后端相同的
  仅显式 `OXO_FLOW_AI_MAX_TOKENS` / 上下文钳制契约；设置后发送 `temperature`。绝不发送
  仅聊天字段（`messages`、`tool_call_id`、嵌套 `function` 包装）。
- **响应解析**：文本是 `output[]` 中 `message` 项里每个 `output_text` 内容片段的拼接；
  `function_call` 输出项成为工具调用（`call_id` 是工具调用 id，参数经
  `parse_tool_calls_strict` 传递）；`input_tokens`/`output_tokens` 映射为
  `prompt_tokens`/`completion_tokens`，`input_tokens_details.cached_tokens` 映射为
  `cache_read_tokens`；`status: "incomplete"` 且原因为 `max_output_tokens` 时映射为完成原因
  `length`，使编排器的截断守卫触发；缺失或空的 `output` 数组是明确的提供方错误。
- **传输**：与 Chat Completions 后端相同的 HTTP 客户端、`Authorization: Bearer` 头、
  重试/退避、超时、`Retry-After` 和脱敏错误分类。端点规范化保留 `/responses` URL，
  对带版本段的基础地址追加 `/responses`（`.../v1` → `.../v1/responses`），对裸主机追加
  `/v1/responses`。

### Web translate 提供方回退 {#web-translate-provider-fallback}

`POST /api/ai/translate` 是唯一具有跨提供方回退链的界面（CLI 和 Web chat 只解析一个提供方）。默认 `auto` 依次尝试：操作用户提供方、配置的运行时提供方、环境发现的 Claude/OpenAI/Ollama——同一凭据耗尽时仍能翻译意图的链。响应可归属：顶层 `provider`、`model`、`fallback_used` 和 `attempts[]`（`{provider, model, success, reason}`）说明具体哪个后端生成流水线及此前失败原因（缓存命中返回原归属）。每次回退记录含 from/to 提供方、模型和先前失败的警告。链耗尽时结构化 `400 AI_TRANSLATE_ERROR` 指明最后提供方/模型和编排原因（如 `Agent exceeded max rounds (10)`）。提供方超时的 `504 AI_TIMEOUT` `detail` 指明最后尝试提供方；整条路由预算到期返回通用 504 detail（最后尝试尚未可知时丢弃链 future）。

**已计费尝试是终止的。** 可能已向提供方计费的失败——轮次耗尽、空或无效响应、工具错误——停止回退链，而非尝试下一候选，避免第二份凭据为一次生成重复付费。只有无 completion 证据的失败（网络、认证、限流、HTTP 5xx、超时）才落到下一提供方。因此 `Agent exceeded max rounds` 尝试不能由回退挽救：`auto` 下请求仍以链耗尽的 `400` 结束，并指明最大轮次原因。

设置 `OXO_FLOW_AI_FALLBACK=disabled` 将链限制为首个可用提供方（操作用户的，否则运行时）。这是支出边界开关：显式提供方固定后不会再用其他凭据。单独显式 `OXO_FLOW_AI_PROVIDER` **不会**禁用链——默认 `auto` 为韧性保留链——因此需要绝对固定时设置此开关。无法识别的值警告并保持 `auto`。归属绝不包含 API 密钥或端点 URL。CLI `template --ai` 的失败（返回的错误和团队配置的 `task contract` / `review` WARN 行）使用相同的脱敏归因类别，完整错误详情仅留在 DEBUG 日志。单提供商 Web 操作（`POST /api/ai/explain`、`/api/ai/interpret`、`/api/ai/optimize`）和聊天应用相同的净化提供商错误消息（提供商 + 类别，不含端点 URL 或上游响应体）；这些操作受 `OXO_FLOW_AI_TIMEOUT_SECS` 限制，到期返回 `504 AI_TIMEOUT`。

---

## 配置 {#configuration}

### 全局配置（`~/.oxo-flow/ai_config.json`） {#global-config-oxo-flowai_configjson}

```json
{
  "provider": "deepseek",
  "model": "deepseek-v4-pro",
  "api_key": "sk-<YOUR-KEY>",
  "api_url": "",
  "temperature": 0.2
}
```

`temperature`（可选，0–2 的有限数字）是该保存层应用的采样温度；缺省或 `null` 表示采用提供方默认值。Web 服务器**只**持久化该字段——绝不写入或清空 CLI 文件的 `provider`、`api_url`、`model` 或 `api_key`（issue #1785）。每次源自 Web 的重配置（`POST /api/ai/config`、应用到运行时的 `PUT /api/ai/config/*` 保存、DB 恢复以及平台 `[ai]` 层级）都逐字节保留 CLI 已保存的提供商、端点、模型和凭据，因此 `oxo-flow ai ...` 继续解析 `oxo-flow ai setup` 所保存的内容。Web 在设置保存和 DB 恢复时保留已持久化的温度；只有平台配置文件缺少 `temperature` 时才会将其重置。若文件原本不存在，Web 温度保存会创建仅含温度字段的配置（`"provider": ""`），读回时静默视为“无已保存提供商层级”——绝不产生未知提供商警告；文件不存在时清除温度是空操作。CLI 自身的 `oxo-flow ai setup` 是文件 provider、端点、模型和凭据字段的唯一写入者；在 CLI 内部，保存未携带 API 密钥时仅在提供方不变的前提下保留已存密钥——通过 `ai setup` 切换提供方会清空它。

设置 `OXO_FLOW_AI_CONFIG` 可同时重定向读写位置。它是测试和 CI 的隔离开关：设置期间跳过旧版 `~/.config/oxo-flow/ai_config.json` 迁移回退，重定向进程不能触碰用户真实配置。未设置（默认）保持上述 `$HOME` 路径。

### 工作流级配置（`.oxoflow` 的 `[ai]` 段） {#workflow-level-config-ai-section-in-oxoflow}

```toml
[ai]
enabled = true
provider = "deepseek"
max_retries = 5
auto_fix = "ask"    # recovery write mode: "ask" (default) | "always" | "never"
model = "deepseek-v4-flash"
temperature = 0.2    # sampling temperature: finite number 0.0-2.0 (E027 otherwise)
team_profile = "compact"    # "compact" | "full"
```

`auto_fix` 控制恢复路径可对 AI 提议的工作流补丁执行何种写入。该模式叠加在模型自身安全判决和 TOML 验证之上，绝不绕过二者。无论模式如何，每个补丁写入前都验证：必须解析为完整工作流，且不得丢失原文件声明的任何内容，因此部分“变更部分”响应会被拒绝，而非作为完整替代写入。“必须保留”集合从解析后的工作流模型读取，不手工计数：

- 原文件的每条规则**名称**都必须仍在——同数量重命名或规则交换也被拒绝，不仅是数量减少；`[[rules]]` / `[[include]]` / `[[references]]` 的**数量**不得减少；
- 通配符扇出表 `[[values]]`、`[[sample_groups]]`、`[[pairs]]` 数量不得减少；
- 任何 `[config]` 键不得消失。

被拒绝的修复使工作流逐字节不变；接受的修复原子写入，并在旁边保留 `<workflow>.bak`：

- `ask`（默认）——交互终端写入前 y/N 提示；非交互会话（CI、脚本）拒绝并解释，因此无头运行绝不会静默重写工作流。
- `always`——自动应用安全修复（安全评估标记不安全的补丁只显示，绝不写入）。
- `never`——只报告，绝不修改。

应用的修复无论由哪种模式授权，都触发验证修复循环：使用更新工作流执行一次有界验证重跑，然后结果写入检查点 `repair_record`（见下方恢复流程和 [`run --ai-recover`](../commands/run.md#ai-error-recovery-ai-recover)）。

### 提供方与模型优先级 {#provider-and-model-precedence}

每个 AI 任务界面——`template --ai`、`env create --ai`、`ai explain`，以及 `validate`、`lint`、`dry-run`、`debug`、`report`、`run` 的 AI 分析/恢复——在构建提供方前解析同一配置链（`AiConfig::resolve_chain_with_env`）。后层覆盖前层：

1. 硬编码默认值
2. 全局配置文件（`~/.oxo-flow/ai_config.json`）
3. 环境（`OXO_FLOW_AI_PROVIDER`、`OXO_FLOW_AI_MODEL`、`OXO_FLOW_AI_API_URL` 及各提供方凭据变量）
4. 项目 `.oxo-flow/ai.toml`（工作流目录；`template --ai` 等无工作流命令为调用目录）
5. 工作流 `[ai]` 段
6. CLI 标志——当前无标志选择提供方或模型；`--ai-max-retries` 和 `--ai-team-profile` 在此层覆盖各自设置

`OXO_FLOW_AI_PROVIDER=disabled` 是唯一例外：它固定在所有层之上，项目或工作流提供方不能覆盖。解析出的 `provider`、`model` 和 `temperature` 会**应用**到后端——声明 `provider = "ollama"` 和 `model = "qwen3"` 的工作流精确使用该后端和模型，即使 shell 导出其他提供方。`[ai] temperature` 必须是 0 到 2 之间的有限数字：工作流解析器将其他值拒绝为 E027，全局/项目文件读取器则警告并忽略无效的已存温度。`template --ai` 的 Full profile 会在两个有界契约/审阅辅助调用中刻意将其覆盖为 `0.2`。

提供方专属值按最终提供方类型解析，不从低层携带：该提供方的环境凭据（或 `OXO_FLOW_AI_API_KEY`）优先于保存配置密钥；保存配置的**密钥、端点、模型**仅在同属一个提供方时复用。因此切换到 `claude` 的工作流绝不会把保存的 DeepSeek 密钥、端点或模型发给 Anthropic。无任何层选择提供方时，按规范的环境 → 保存配置 → 自动检测链选择后端，零配置 shell 继续可用；工作流/项目 `model` 仍在上层应用。

状态/检查界面（`oxo-flow ai`、`oxo-flow ai test`）只报告进程环境 + 保存配置——它们不接收工作流，因此无项目/工作流层。

### 降级模式与结构化原因 {#degraded-mode-and-structured-reasons}

AI 已启用（`[ai] enabled = true` 或显式 `--ai`）但解析链无可用提供方时，可无 AI 继续的命令（`validate`、`lint`、`dry-run`、`debug`、`report`、`run` 恢复路径）打印并记录结构化原因，而非静默跳过：

```
⚠ AI degraded [AI_CREDENTIAL_MISSING]: provider 'claude' is selected but no
usable credential was found — Set ANTHROPIC_AUTH_TOKEN (or OXO_FLOW_AI_API_KEY),
or run 'oxo-flow ai setup' to save one
```

稳定码为 `AI_DISABLED_BY_ENV`（`OXO_FLOW_AI_PROVIDER=disabled` 固定）、`AI_PROVIDER_INVALID`（提供方名无法解析）、`AI_CREDENTIAL_MISSING`（已选提供方无可用凭据）、`AI_NOT_CONFIGURED`（任何地方都未选择）。无 AI 无法运行的命令（`template --ai`、`env create --ai`）在错误路径以同一结构化原因失败。请求中途的提供方类型失败是另一类降级（见[提供方失败处理](#provider-failure-handling)）。

### 生成团队 profile {#generation-team-profiles}

`template --ai` 运行一个带引擎门禁纠正循环的生成代理（**compact**，默认）。**full** profile 在其周围增加三个 Scientist Team 角色：

| 角色 | 阶段 | 成本 | 职责 |
|---|---|---|---|
| Task contract | 生成前 | 一次小规模低温调用 | 将欠明确意图标准化为显式契约（目标、输入、输出、决策） |
| Curator | 生成前 | 零——确定性检索 | 从内嵌知识库汇集 Bioconda 工具候选、领域流程和流水线图转换，使生成无需付费轮次查找知识 |
| Independent review | 生成后 | 一次小规模低温调用 | 全新评估实例按契约评判产物；`request_changes` 判决触发恰好一次带发现的重生成 |

每次调用用 `template --ai --ai-team-profile full` 启用，或项目级 `[ai] team_profile = "full"`。重生成只有同样通过验证才替换草稿；实测消融中约 7% 运行触发，聚合门禁通过略低于 compact，但挽救零散困难档单元。compact 仍为默认；测量记录在 `eval/frontier/`。

### 环境变量 {#environment-variables}

| 变量 | 说明 | 默认 |
|---|---|---|
| `OXO_FLOW_AI_PROVIDER` | 提供方：`deepseek`、`claude`、`openai`、`openai-responses`、`ollama` 或 `disabled`。`openai` 使用 Chat Completions（`/chat/completions`）；`openai-responses` 使用 OpenAI Responses API（`/responses`）且仅显式选择——绝不自动检测。显式 `disabled` 被固定：优先于保存配置；Web 服务端拒绝仅运行时 AI 配置端点（`409 AI_DISABLED_BY_ENV`），保存持久设置但不应用（`applied_to_runtime: false`），连通测试返回 `disabled` 且不拨号 | 未设置：从凭据自动检测；均无法解析时才 `disabled` |
| `OXO_FLOW_AI_API_KEY` | 通用 API 密钥（所有提供方回退） | — |
| `OXO_FLOW_AI_API_URL` | 自定义 API 端点 URL。空值或纯空白视为未设置，采用提供方默认值（issue #1700） | （提供方默认） |
| `OXO_FLOW_AI_MODEL` | 模型名称覆盖。空值或纯空白视为未设置，采用提供方默认值（issue #1700） | （提供方默认） |
| `OXO_FLOW_AI_CONFIG` | 显式 AI 配置文件路径，读写均使用。设置即权威：跳过旧版 `~/.config/oxo-flow/ai_config.json` 迁移回退，重定向进程不会读写 `$HOME` 文件。空值忽略；相对路径锚定进程 cwd，保存时创建父目录。源自 Web 的重配置只持久化采样 `temperature` 字段，绝不写入或清空 `provider`/`api_url`/`model`/`api_key`（issue #1785）。测试和 CI 的隔离开关（某 Web 集成测试曾覆盖运营者真实配置） | `$HOME/.oxo-flow/ai_config.json` |
| `OXO_FLOW_AI_SESSION_DIR` | AI 会话归档目录（CLI AI 命令及 Web chat/translate 代理循环）。空 = 未设置。测试和 CI 指向 scratch 目录，避免归档落入运营者真实归档 | 存在项目本地 `.oxo-flow` 时为 `<cwd>/.oxo-flow/ai_sessions`，否则 `$HOME/.oxo-flow/ai_sessions` |
| `OXO_FLOW_AI_MAX_TOKENS` | 输出 token 上限。Anthropic Messages 后端始终发送；为推理块计入 `max_tokens` 的思考型后端校准（如 Anthropic 兼容端点后的 DeepSeek/GLM）——旧 4096 默认在产生文字前截断。OpenAI 兼容请求仅在显式设置时以 `max_tokens` 发送（未设置则省略，用端点默认；无效值警告一次并继续省略）。字段刻意用 `max_tokens`——所有测试网关接受的形状；要求 `max_completion_tokens` 的端点（部分 OpenAI 推理模型）不自动映射，那里应保持未设置。`openai-responses` 后端遵循相同的仅显式契约，使用 Responses API 自己的字段名 `max_output_tokens`。Ollama 忽略 | `16384`（Claude）/ 未设置（OpenAI 兼容，含 `openai-responses`） |
| `OXO_FLOW_AI_CONTEXT_TOKENS` | 为代理较小模型的第三方代理声明上下文窗口（如 `131072`）。共享估算/钳制在发送输出预算前从窗口扣除估算输入（1.5× 安全系数 + 4096 token 余量，下限 1024）。Claude 后端始终应用；OpenAI 兼容仅在显式设置 `OXO_FLOW_AI_MAX_TOKENS` 时应用。未设置 = 不钳制（真实 Anthropic 模型在服务端确定窗口）。Ollama 忽略 | 未设置 |
| `OXO_FLOW_AI_FALLBACK` | Web `POST /api/ai/translate` 提供方回退策略：`auto` 保留链（操作用户 → 配置运行时 → 环境发现 Claude/OpenAI/Ollama）并每次回退警告；`disabled` 限制为首个可用提供方（操作用户的，否则运行时），提供方固定不能花其他凭据。无法识别的值警告并保持 `auto`。不影响 CLI 或 Web chat | `auto` |
| `OXO_FLOW_AI_TIMEOUT_SECS` | AI 提供方调用单次请求超时。一次运营观察中某 Anthropic 兼容端点后的 GLM 思考轮耗时 145 秒，被旧 120 秒默认中途杀死——这是证明默认值的单提供方/单主机观察，**不是基准**。慢端点应同时提高它与 `OXO_FLOW_AI_MAX_TOKENS`。也限制非流式 Web AI JSON 路由（`/api/chat/send/json`、`/api/ai/translate`、`/api/ai/explain`、`/api/ai/interpret`、`/api/ai/optimize`）总预算，到期返回 `504 AI_TIMEOUT`——路由预算比提供方超时低 1 秒，超时类提供方错误映射同一 504 | `300` |
| `DEEPSEEK_API_KEY` | DeepSeek（OpenAI 兼容） | — |
| `DEEPSEEK_BASE_URL` | 自定义 DeepSeek 端点 | `https://api.deepseek.com/v1/chat/completions` |
| `ANTHROPIC_AUTH_TOKEN` | Anthropic 兼容 API 密钥（Anthropic SDK 和网关部署导出的变量） | — |
| `ANTHROPIC_API_KEY` | `ANTHROPIC_AUTH_TOKEN` 别名 | — |
| `CLAUDE_API_KEY` | `ANTHROPIC_AUTH_TOKEN` 别名 | — |
| `ANTHROPIC_MODEL` | Claude 模型覆盖 | `claude-sonnet-4-20250514` |
| `ANTHROPIC_BASE_URL` | 自定义 Anthropic 端点 | `https://api.anthropic.com/v1/messages` |
| `OPENAI_API_KEY` | OpenAI API 密钥（`openai` 与 `openai-responses` 共享） | — |
| `OPENAI_MODEL` | OpenAI 模型覆盖（`openai` 与 `openai-responses` 共享） | `gpt-4o` |
| `OPENAI_BASE_URL` | 自定义 OpenAI 家族端点：所选协议的基础或完整端点——Chat Completions（`openai`）追加 `/chat/completions`，Responses API（`openai-responses`）追加 `/responses` | `https://api.openai.com/v1/chat/completions`（`openai`）/ `https://api.openai.com/v1/responses`（`openai-responses`） |
| `OLLAMA_HOST` | Ollama 服务端地址（显式 opt-in——无需密钥）；规范化仅检查 URL 路径，包含 `chat` 或 `v1` 的主机名不会被误判为路由 | —（未设置 = 不检测；裸主机规范化为 `<host>/api/chat`） |
| `OLLAMA_MODEL` | Ollama 模型覆盖 | `llama3` |

端点规范化仅检查 URL 路径（绝不检查主机名），并将查询字符串或片段保留在追加后缀之后：Claude 追加 `/v1/messages`；OpenAI/DeepSeek 在带版本段的路径后追加 `/chat/completions`（否则追加 `/v1/chat/completions`）；`openai-responses` 保留以 `/responses` 结尾的路径，对带版本的路径追加 `/responses`（否则追加 `/v1/responses`）；Ollama 追加 `/api/chat`。两种 OpenAI 协议绝不互相改写：`openai` 拒绝以 `/responses` 结尾的 URL，给出指明 `openai-responses` 的配置错误；`openai-responses` 拒绝以 `/chat/completions` 结尾的 URL，给出指明 `openai` 的错误。

**零配置自动检测**：`OXO_FLOW_AI_PROVIDER` 未设置（或为空）且无保存配置时，严格按以下顺序查找标准凭据——`ANTHROPIC_AUTH_TOKEN` / `ANTHROPIC_API_KEY` / `CLAUDE_API_KEY` → claude，`OPENAI_API_KEY` → openai，`DEEPSEEK_API_KEY` → deepseek，`OLLAMA_HOST` → ollama。仅 `OPENAI_API_KEY` 始终选择 Chat Completions 协议；Responses API 绝不自动检测——需显式选择 `openai-responses`（`OXO_FLOW_AI_PROVIDER`、保存配置、平台配置或 Settings）。仅导出 `ANTHROPIC_AUTH_TOKEN` + `ANTHROPIC_BASE_URL` + `ANTHROPIC_MODEL` 的网关无需任何 oxo-flow 专属配置。显式 `OXO_FLOW_AI_PROVIDER`（含 `disabled`）始终优先；保存的 Settings 配置优先于自动检测；设置提供方但无任何凭据时解析为 disabled，而非发起注定失败请求；纯空白凭据视为缺失。

---

## 工作原理 {#how-it-works}

AI 代理组合多个构建时编译进二进制的内嵌知识源。当前精确记录数由 `oxo-flow ai` 和 `knowledge_meta.json` 暴露；不要在论文或发布声明中硬编码目录数量。

1. **工具参考数据**：常见生信工具及资源指导，加仅厂商 10x 条目（`cellranger-arc`、`spaceranger`）教授基于镜像的环境语法——`docker` 或 `singularity`，绝不是无效 `container` 键——以及指向版本固定 Bioconda/Bioconductor R 包的 RCTD/spacexr 条目。
2. **Bioconda 工具记录**：版本和描述，通过 `lookup_tool` 按需查询。
3. **bioSkills 记录**：领域流程、命令和注意事项，按检测类型匹配或通过 `lookup_skill` 查询。
4. **流水线图转换**：通过 `lookup_pipeline` 查询多步拓扑设计。
5. **技能协议文档**：通过 `lookup_doc` 每次获取一份。

token 效率：内嵌数据**绝不整体加入 LLM 上下文**。只注入按需工具查询（每结果约 1 KB）和领域匹配技能摘要（每领域最多 3 条）——其余保留在二进制中直到需要。唯一有意例外是 `lookup_doc`，其完整协议响应按设计更大（每份约 2–5K tokens），仍严格按需，一次一个技能。

代理会：

1. 分析意图（检测类型、提到的工具）。
2. 匹配相关 bioSkills 领域并注入精选专业知识。
3. 从参考表选择工具，通过 Bioconda 数据库验证当前版本。
4. 设计依赖正确的 DAG（可选查询流水线图获取拓扑）。
5. 按工具需求设置资源。
6. 为每规则选择环境：调用外部工具的规则使用版本固定的 conda/容器环境；仅用 shell 内建或标准 POSIX 工具的规则使用系统环境（无 `[rules.environment]` 表）——绝不为 `echo` 或 `coreutils` 固定 conda。
7. 生成有效 `.oxoflow` TOML。
8. 按引擎 schema 验证；失败时错误反馈进纠正循环（由 `--ai-max-retries` 限制），因此错误方言输出被修复，而非带警告写入（CLI 和 Web 共享同一生成人格）。

### 自定义技能 {#custom-skills}

用户定义 `.skill.toml`（从 `~/.oxo-flow/skills` 和 `<project>/.oxo-flow/skills` 发现）可通过 `[ai] skills = [...]` 逐工作流激活——其 `prompt_additions` 附加到系统提示词。见[自定义技能](./custom-skills.md)。

### 会话日志 {#session-logs}

> **直接操作 oxo-flow 的代理**还应遵循[代理安全与工作区纪律](../how-to/agent-safety.md)：输入只读，变更有快照和日志，所有探测限于项目内同一 scratch 树。

每次 AI 交互记录到 `.oxo-flow/ai_sessions/`，用于审计和调试：

```json
{
  "id": "20260809-230000-template-a1b2c3d4",
  "command": "template",
  "user_intent": "RNA-seq with STAR and DESeq2",
  "provider": "deepseek",
  "model": "deepseek-v4-pro",
  "total_usage": {
    "prompt_tokens": 1234,
    "completion_tokens": 432,
    "cache_read_tokens": 800,
    "cache_creation_tokens": 200
  },
  "outcome": "success",
  "confidence": 0.91
}
```

### 归档保证 {#archive-guarantees}

- **失败也归档。** 中止运行（提供方错误、轮次上限、取消、客户端断开）持久化 `outcome: "Failed"`、`error` 原因和累积转录/用量——事后分析所需记录，而非空目录。成功运行归档 `outcome: "Success"`。流式 Web 路由（`POST /api/chat/send`、`POST /api/ai/translate/stream`）上的客户端断开会取消 agent 循环并恰好归档一条原因为 `cancelled by caller` 的 `Failed` 记录（issue #1782），已花费的轮次绝不会失去事后记录。在所有 agent 循环界面（CLI 与 Web）上，归档的 `error`/原因均为脱敏后的归因类别（不含端点 URL 或上游响应体；失败的工具调用保留其自身的可操作消息，绝不携带传输 URL）——完整提供方错误仅留在服务端 DEBUG 日志，会话归档写入失败会记录 WARN。对于 CLI 分析界面（`ai explain`、`ai recover`、`validate --ai`、`dry-run --ai`、`lint --ai`、`debug --ai`），会话携带工作流路径和对话记录（issue #1697）——每次实际交换的 assistant 回答都按顺序归档（issue #1736）：普通 `explain`、`recover`、`validate --ai`、`lint --ai`、`dry-run --ai` 与 `debug --ai` 为 `[system, user, assistant]`；explain 重试成功与 recover 纠正路径为 `[system, user, assistant, user, assistant]`。
- **写入防崩溃。** 每会话序列化到同目录临时兄弟文件并原子 rename，并发读者（或 `oxo-flow ai` 状态扫描）始终看到完整 JSON，不会看到部分写入。
- **新归档绝不清理。** 每目录保留最新 200 个会话，但十分钟内文件豁免：几秒前归档的运行——或运营者正在检查的会话——绝不会被并发写入者轮转掉。
- **测试进程不触碰运营者归档。** 单测完全跳过会话写入；集成测试将 `OXO_FLOW_AI_SESSION_DIR` 指向 scratch。共享 HPC 家目录或只读项目树可设置此变量重定位归档：

  ```bash
  export OXO_FLOW_AI_SESSION_DIR=/scratch/$USER/oxo-flow-sessions
  ```

- **`scripted` 测试后端不能安装到生产。** 构造函数仅在测试构建（`cfg(test)`）或 `test-scripted` Cargo feature（仅 dev-dependencies）下存在，真实服务端绝不能运行 stub 提供方——浏览器测试中的 `Rate limited by scripted` 归档来自单测写入真实归档，该路径现已关闭。

`prompt_tokens` 是**完整提示词账单**：支持缓存的 Anthropic 兼容端点包括 `cache_read_tokens`（来自提供方提示缓存）和 `cache_creation_tokens`（写入缓存）；DeepSeek 原生和 OpenAI 兼容端点以各自形状（分别为 `prompt_cache_hit_tokens` 和 `prompt_tokens_details.cached_tokens`）报告相同拆分，折叠进 `cache_read_tokens`——DeepSeek 无缓存写计数，因此 `cache_creation_tokens` 保持 0）。Responses API 在 `input_tokens_details.cached_tokens` 下报告相同的 OpenAI 缓存计数，其 `input_tokens`/`output_tokens` 映射为 `prompt_tokens`/`completion_tokens`。跨提供方 token 总量可比较，同时保留缓存拆分用于成本估算——缓存读取账单低于输入费率，缓存写入高于输入费率。缓存记账引入前写入的会话只有两个基础计数，仍可不变加载。

---

## 提供方比较 {#provider-comparison}

| 提供方 | 模型示例 | 成本（每 1M tokens） | 质量 | 设置 |
|---|---|---|---|---|
| DeepSeek | DeepSeek v4-pro、DeepSeek v4-flash | 输入约 $0.14–$0.28，输出约 $0.55–$1.10 | 高 | API 密钥（`DEEPSEEK_API_KEY`） |
| OpenAI 兼容 | Groq LLaMA、Together、Azure | 不定 | 高 | API 密钥 |
| OpenAI Responses | GPT-4o 及其他支持 Responses 的 `/responses` 模型 | 不定 | 高 | API 密钥（`OPENAI_API_KEY`；显式 `openai-responses`） |
| Anthropic 兼容 | Claude Sonnet 4 | 不定（输入 $3–$15） | 最佳 | API 密钥 |
| 本地 | Ollama（llama3、mistral 等） | 免费 | 中等 | 本地安装 |

**建议**：高吞吐 OpenAI 兼容提供方（如 DeepSeek、Groq）为生信工作流提供最佳性价比。

## 完整命令参考 {#complete-command-reference}

| 命令 | AI 标志 | 自动检测 | 功能 |
|---|---|---|---|
| `oxo-flow ai` | — | — | 快速状态：提供方、模型、端点、连通性、会话数 |
| `oxo-flow ai test` | — | — | 完整自测：连通 + 生成 + 分析（测试 AI 集成本身，不是工作流；工作流测试用 [`oxo-flow test`](../commands/test.md)）。仅当三项检查全部 PASS 时以 0 退出；FAIL、WARN 或提供方错误均以非零退出 |
| `oxo-flow ai setup` | — | — | 交互向导：选择提供方、输入密钥、保存配置。保存后执行连通性探测：探测失败时打印脱敏原因（仅类别）并以非零退出 |
| `oxo-flow ai explain WORKFLOW` | — | — | 三层解释（概览 → 步骤 → 科学审阅） |
| `oxo-flow ai explain WORKFLOW --step RULE` | — | — | 聚焦单规则 |
| `oxo-flow ai explain WORKFLOW --level beginner\|expert` | — | — | 解释深度（默认 `beginner`） |
| `oxo-flow ai explain WORKFLOW --json` | — | — | 机器可读骨架 + 文字（stdout 纯 JSON） |
| `oxo-flow template "X" --ai` | 必需 | ❌ | 自然语言 → .oxoflow 文件 |
| `oxo-flow template "X" --ai --from-url URL` | 必需 | ❌ | 以网页为参考生成 |
| `oxo-flow template "X" --ai --from-file PATH` | 必需 | ❌ | 以本地文件为参考生成 |
| `oxo-flow template "X" --ai -o PATH` | 必需 | ❌ | 写入指定路径 |
| `oxo-flow template "X" --ai --ai-max-retries N` | 必需 | ❌ | 覆盖最大纠正轮次（0-100 整数；超出范围被拒绝） |
| `oxo-flow env create "X" --ai` | 必需 | ❌ | 自然语言 → 固定版本 conda 环境 YAML（或 `--backend pixi` 的 pixi TOML） |
| `oxo-flow dry-run WORKFLOW` | 可选 | ✅ | `[ai] enabled=true` 时 AI 分析 |
| `oxo-flow dry-run WORKFLOW --ai` | 强制 | — | 显式 AI 覆盖 |
| `oxo-flow validate WORKFLOW` | 可选 | ✅ | AI 语义验证 |
| `oxo-flow lint WORKFLOW` | 可选 | ✅ | AI 最佳实践 lint |
| `oxo-flow debug WORKFLOW` | 可选 | ✅ | AI 命令解释 |
| `oxo-flow run WORKFLOW` | 可选 | ✅ | 失败时 AI 错误恢复 |
| `oxo-flow run WORKFLOW --ai-recover` | 强制 | — | 显式恢复覆盖 |
| `oxo-flow run WORKFLOW --ai-max-retries N` | 可选 | — | 调用失败时最大 AI 恢复尝试数（默认 1；0-100 整数） |
| `oxo-flow resume CHECKPOINT --ai-recover` | 必需 | — | 重启时诊断 + 修复 |

四个 `--ai-max-retries` 标志（`template`、`run`、`resume` 和 `dry-run`）都接受 0 到 100 的整数；每个命令都会在参数解析阶段拒绝超出该范围的值。

## AI 命令解释（`debug --ai`） {#ai-command-explanation-debug-ai}

用 AI 分析展开后的 shell 命令：

```bash
oxo-flow debug workflow.oxoflow --ai
oxo-flow debug workflow.oxoflow --ai -r specific_rule
```

AI 解释每条命令并标记资源不匹配、缺少标志或参数用法错误等潜在问题。

---

## AI Lint（`lint --ai`） {#ai-linting-lint-ai}

在确定性 linter 之外增加语义最佳实践检查：

```bash
oxo-flow lint workflow.oxoflow --ai
```

---

## AI 工作流分析（`dry-run --ai`） {#ai-workflow-analysis-dry-run-ai}

运行前验证正确性、安全性和资源分配：

```bash
oxo-flow dry-run workflow.oxoflow --ai
```

AI 检查：

- 资源分配与工具建议。
- DAG 结构（缺失依赖、无效边）。
- 安全违规（破坏性命令）。
- 环境声明。
- 最佳实践遵循。

输出含严重度：`[ERROR]`、`[WARNING]`、`[INFO]`。

---

## AI 语义验证（`validate --ai`） {#ai-semantic-validation-validate-ai}

将 schema 验证与 AI 语义分析结合：

```bash
oxo-flow validate workflow.oxoflow --ai
```

---

## AI 错误恢复（`run --ai-recover`） {#ai-error-recovery-run-ai-recover}

工作流失败时，AI 诊断错误并提出修复：

```bash
oxo-flow run workflow.oxoflow --ai-recover
```

预检 BioType 类型准入中止也覆盖：门禁在任何规则运行前拒绝工作流时，该中止进入同一循环——诊断、授权补丁、进程内重新准入，只有补丁工作流通过类型门禁才清除（无子进程重跑，因为尚未执行任何内容）。

**恢复流程：**

1. 规则失败 → 捕获错误签名。
2. AI 匹配已知错误模式（OOM、段错误、缺文件等）。
3. AI 提出根因和有界补丁。
4. 解析后的 `auto_fix` 模式决定谁可写入：`ask`（默认）交互终端 y/N，非交互拒绝；`always` 自动应用安全修复；`never` 只报告。任何模式下生成的 TOML 写入前仍须验证为完整工作流；安全评估标记不安全的补丁只显示。
5. **提议修复写入前验证，被拒绝修复使工作流逐字节不变。** 补丁必须解析为完整工作流（`WorkflowConfig::parse`），且不得丢失原文件已有段——若响应是部分文档（如仅 `[workflow]` 或 `[[rules]]` 片段），会丢弃原规则、`[[include]]` 或 `[[references]]`，则以精确诊断拒绝，不写任何内容。防止模型返回“仅变更部分”而破坏完整流水线。
6. 接受的修复原子写入（同目录临时文件后 rename），修复前文件双重保留：会话归档（`archive_before_modify`）和兄弟 `<workflow>.bak`。只有完整工作流验证、应用 diff 审阅且重跑验证输出后，才称修复已固定。
7. **验证修复**：写入后引擎打印 `REPAIR_APPLIED session_id=<id>`，使用更新工作流尝试**一次**有界验证重跑（`run <workflow> --resume-failed --no-ai-recover`——成功规则保持跳过，失败规则重跑）。重跑结果以稳定 `REPAIR_RERUN_SUCCEEDED` / `REPAIR_RERUN_FAILED` / `REPAIR_RERUN_SKIPPED` 前缀叙述，并记录到检查点 `repair_record`（`{applied, session_id, rerun_attempted, rerun_succeeded, detail, timestamp}`）；重跑完成工作流退出 0，失败保持普通失败路径。重跑带 `--no-ai-recover`，绝不能启动另一修复循环——`REPAIR_*` 前缀是机器可读契约，绝不改写。
8. **纠正围栏轮次与失败提示。** 诊断被接受（`Safe to auto-apply: yes`）但未带 ` ```toml ` 围栏时，发起一次纠正轮次再次索取完整工作流：在指令之前先把诊断回复作为 `assistant` 轮次回显（空回复则折叠进 user 轮次），使严格要求角色交替的提供方接受请求（issue #1696）。诊断或纠正轮次的提供方失败只报告并归档脱敏原因——绝不含端点 URL 或上游响应体（issue #1697）；诊断会话同时归档工作流路径和完整对话记录（诊断回复作为 assistant 轮次，以及纠正轮次执行时的纠正回复，issue #1736）。

### 审阅补丁修复（`run --apply-patch`） {#reviewed-patch-repair-run-apply-patch}

上述应用/验证/审计契约**与界面无关**：修复不必来自模型。`oxo-flow run workflow.oxoflow --apply-patch reviewed.oxoflow` 提供完整、已修复工作流文档（不是 diff），进入*同一*应用路径——相同 `validate_fix` 形状门禁、相同归档 + `.bak`、相同原子写入、相同**一次**有界验证重跑、相同检查点 `repair_record`。唯一差别是会话标签：审阅路径叙述 `REPAIR_APPLIED session_id=reviewed-patch`。Web UI、编辑器或人可把修复交给 CLI，并获得与 AI 决策路径相同的 `REPAIR_RERUN_*` 结果。`--apply-patch` 与 `--ai-recover` 互斥（fail-closed），`--no-ai-recover` 抑制补丁，确保验证重跑绝不应用补丁。

CLI/AI 阻塞项见 `docs/superpowers/audits/industrial-scientific-audit-ledger.md`。

---

## 内嵌知识新鲜度 {#embedded-knowledge-freshness}

知识源在构建时编译进二进制，因此只有重建才变化。每个数据文件由 `crates/oxo-flow-ai/src/knowledge/knowledge_meta.json` 记录——普通 JSON 列出每源记录数、生成时间、自动更新或人工维护：

```json
{
  "sources": {
    "bioconda_tools": {
      "count": 6958,
      "url": "https://conda.anaconda.org/bioconda/channeldata.json",
      "excluded": 6245,
      "data_file": "bioconda_tools.jsonl",
      "generated_at": "2027-01-01T10:46:14Z",
      "auto": true
    }
  },
  "generated_at": "2027-01-01T11:05:29Z"
}
```

`count` 始终等于 `data_file` 记录数——漂移守卫测试在两者分叉时使构建失败。

### 查看新鲜度 {#seeing-freshness}

`oxo-flow ai` 打印 **Knowledge freshness** 段：每源记录数、生成日期、陈旧天数和 `auto`/`manual` 来源。超过 60 天的自动更新源标记 `STALE`。`lookup_tool` 工具响应同样附加新鲜度说明（数据日期 + 记录数），AI 代理可据此判断内嵌数据库时效。

### 更新节奏与 Knowledge Refresh 工作流 {#update-cadence-and-the-knowledge-refresh-workflow}

定时 GitHub Action——**Knowledge Refresh**（`.github/workflows/refresh-knowledge.yml`）——每月 1 日和 16 日 03:00 UTC 运行，也可随时手动 dispatch（Actions → Knowledge Refresh → Run workflow）。它重新拉取各上游源，仅内容变化时重写 JSONL，并打开审阅 PR（`chore(knowledge): automatic knowledge refresh <date>`），列出每源条目数变化。无数据变化则绿色完成且不创建 PR。单个上游失败可容忍——其他源仍刷新，失败报告于 PR 正文。

### 陈旧门禁 {#staleness-gate}

发布流水线在任何 `auto: true` 源超过 60 天（16 天节奏的两倍，容忍一次漏跑）时拒绝 dispatch release。门禁位于 `ci.yml` version-sync job，因此在任何版本 bump 或 tag 创建前阻断陈旧快照。人工维护源（`auto: false`）豁免——新鲜度由维护者决定。发布被阻时运行 Knowledge Refresh，合并 PR，再 dispatch release。

---

## 故障排除 {#troubleshooting}

### “AI provider not configured” {#ai-provider-not-configured}

```bash
# Check your configuration
oxo-flow ai                    # Shows provider status and connectivity
echo $OXO_FLOW_AI_PROVIDER     # Should not be empty or "disabled"

# Set up any provider
export OXO_FLOW_AI_PROVIDER=<provider>
# then the matching credential:
#   deepseek → DEEPSEEK_API_KEY, openai → OPENAI_API_KEY,
#   openai-responses → OPENAI_API_KEY,
#   claude → ANTHROPIC_AUTH_TOKEN, ollama → OLLAMA_HOST (no key)
```

### “AI response did not contain valid TOML” {#ai-response-did-not-contain-valid-toml}

AI 返回响应不含有效 `.oxoflow` TOML。较罕见——用更具体描述重试。

### 限流 {#rate-limiting}

遇到限流错误时等待几秒重试。生产使用可升级 API 套餐或切换到更高限流提供方。

---

## 实现说明 {#implementation-notes}

- AI 栈五层：L1 Provider → L2 Knowledge/Config → L3 Agent/Tools → L4 命令集成（template、dry-run、validate、lint、debug、run、resume、ai）→ 会话归档。`oxo-flow-ai` 拥有 L1–L3，`oxo-flow-cli` 拥有 L4，`oxo-flow-web` 基于 `oxo-flow-ai` 集成 Web 界面。
- 提供方在启动时选择（`OXO_FLOW_AI_PROVIDER`），通过 `AiProviderRegistry::global()` 初始化一次（Web crate `crates/oxo-flow-web/src/ai_provider.rs`）。`POST /api/ai/test` 为 single-flight，结果缓存 10 秒。
- `scripted` 测试后端从生产构建编译排除：构造函数仅在 `cfg(test)` 或 `test-scripted` Cargo feature 下存在，后者仅 dev-dependencies 启用（issue #1040 B3），真实服务端不能安装 stub 提供方。
- 工作流生成统一（issue #342）：CLI `template --ai`、`POST /api/ai/translate` 和流水线意图 Web chat 都通过 `Orchestrator` 工具调用 + 验证反馈循环运行共享 `PipelineGenAgent`（`oxo-flow-ai`，`src/agent/pipeline_gen.rs`），仅在提供方解析、工具策略、会话目的地和展示上不同。Web chat 确定性路由每条消息（issue #1040 P2-4，`domains/chat/intent.rs`——关键词/模式分类器，无额外模型调用）：对话轮次以一次纯文本 completion 回答（`mode: "chat"`），流水线意图轮次（工作流词汇、组学检测、附件数据或 `run_id` 范围）运行生成。Web 保留确定性模板关键词回退和每用户提供方/缓存。
- harness 范围标志 `template --ai --ai-contract-feedback`（issue #1315）通过 `ai_template.rs` 的 `contract_feedback_errors` 将引擎 BioType（`TYPE-*`）、科学预检（`SCI-*`）和 `deep_check`（`D00*`）**阻断**发现加入验证反馈（复用 `check_workflow_types` / `analyze_scientific_constraints` / `compute_deep_check`）。建议性发现在共享入口过滤（issue #1445 L3c）：deep-check 警告（D003 binary-not-in-PATH / D004 reference-path-not-found 及 D002/D005/D006）、不可验证边 `TYPE-008`/`TYPE-009`/`TYPE-010`、`oxo_flow_core::scientific_catalog::ADVISORY_SCI_CODES` 中的建议 `SCI-*` 绝不反馈，因此仅建议的草稿首轮即验证。标志默认关闭——普通 `template --ai` 反馈保持语法 + 结构——用于预注册匹配三臂消融（Arm A `unconstrained` / Arm B `syntax-only` / Arm C `full-contract`）。
- 可选 Scientist Team profile 为 `--ai-team-profile full` / `[ai] team_profile`（`oxo-flow-ai`，`src/agent/team.rs`：有界任务契约、确定性 Curator 简报、独立审阅及一次有界修复）；compact 为发布默认。

## 路线图 {#roadmap}

| 阶段 | 功能 | 状态 |
|---|---|---|
| 阶段 1 | AI 模板生成 | 已实现但未证明 |
| 阶段 2 | AI dry-run + validate 分析 | 已实现但未证明 |
| 阶段 3 | AI 错误恢复（`--ai-recover`） | 原型；验证修复循环（原子补丁、`--resume-failed` 重跑、检查点 `repair_record`）及 6/13 seeded campaign 结果记录于 Vision/ROADMAP |
| 阶段 4 | 作用域级 AI 配置、AI 插件类型（仅 trait 界面——无 loader，见 `oxo_flow_ai::plugin`） | 原型 / 工作流作用域策略未完全强制执行 |
| 阶段 5 | MCP/技能生态 | 原型 / 通用 MCP token 释放由 `OXO_FLOW_MCP_TRUSTED_ORIGINS` 按来源门禁，模型发起外向抓取需数据释放决策（`OXO_FLOW_AI_FETCH_TRUSTED_ORIGINS` 预授权精确来源；非交互会话拒绝）（见[自定义技能](custom-skills.md)） |
| 阶段 6 | 工作流解释（`ai explain`） | 已实现但未证明 |
| 阶段 7 | 提供方失败处理 | 已实现但未证明；畸形工具参数 fail-closed |

完整设计规格见 `docs/superpowers/specs/2026-08-09-ai-native-cli-design.md`（仓库根目录，不包含在发布文档中）。
