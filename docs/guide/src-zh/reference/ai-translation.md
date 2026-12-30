# AI 翻译层 {#ai-translation-layer}

!!! info "中文翻译说明"
    本页由 coding agent 直接依据英文原文逐页翻译；命令、代码、路径和诊断标识符保持不变。如语义存在疑问，请以英文原文为准；欢迎提交术语或译文修正。

    [阅读英文原文](https://oxo-flow-docs.invalid/latest/reference/ai-translation/)

> **信任边界**：AI 可以读取和建议——它**不能**写入数据库、派生进程或修改文件。每个 AI 动作都是需要人类确认的提案。

## 概述 {#overview}

AI 翻译层将自然语言描述的生信分析转换为经验证的 `.oxoflow` 流水线。它调用确定性的 Core API 端点——不会绕过它们。

```
Intent (NL) → AI Translator → /api/pipelines/validate → Validated .oxoflow
                  │
                  └─ Template keyword match → prompt hints + failure suggestion
                     (deterministic, zero AI cost — never produces a pipeline)
```

## 端点 {#endpoints}

### POST /api/ai/translate {#post-apiaitranslate}

将自然语言意图转换为经验证的 `.oxoflow` 流水线。

```
Input:  { intent: "RNA-seq, PE, hg38, STAR + featureCounts, strand-specific" }
Process (one harness across all generation surfaces):
  1. The shared `PipelineGenAgent` (oxo-flow-ai) runs through the agent
     orchestrator: engine-accurate prompt, read-only knowledge tools
     (Bioconda lookup, bioSkills, pipeline graph), and the provider
     fallback chain (the caller's own provider → configured provider →
     env-discovered Claude → OpenAI → Ollama; `OXO_FLOW_AI_FALLBACK=disabled`
     limits it to the first usable provider). A runtime configured for
     `openai-responses` does not add an env-discovered Chat Completions
     candidate (both OpenAI-family protocols share `OPENAI_API_KEY`)
  2. Requests fail fast with a structured `AI_NOT_CONFIGURED` error when
     no provider is usable
  3. Template names enter the prompt as hints; keyword matching also
     shapes the structured failure message when AI generation fails
     ("Try the '{name}' template") — it never produces a pipeline
  4. Every draft is validated by the engine via the web workflow service;
     validation errors feed the orchestrator's correction loop (bounded)
Output: { pipeline_id, toml_content, explanation, alternatives, confidence,
          provider, model, fallback_used, attempts }
```

**草稿 ID 语义**：返回的 `pipeline_id` 是未保存草稿 ID——
生成的 TOML 仅存在于服务器内存请求缓存中，绝不持久化到流水线存储。
`GET /api/pipelines/{pipeline_id}`
对其返回 404。如需保留翻译后的流水线，请自行保存返回的
`toml_content`（例如通过
`POST /api/pipelines` 或
`oxo-flow run`），再把得到的已保存 ID 传给
`POST /api/ai/optimize`。

归因字段为附加字段：`provider`/`model` 指明实际生成流水线的后端，`fallback_used` 表示更早的提供商是否失败，`attempts[]`（`{provider, model, success, reason}`）按顺序记录每次尝试及失败原因。每次回退均记录警告；链耗尽时返回结构化错误，指明最后提供商/模型及原因（包括 `Agent exceeded max rounds (N)`）。计费尝试（达到最大轮次、空/无效响应、工具错误）后链即停止；仅网络、认证、限流、5xx 和超时失败会继续下一提供商——支出防护见[翻译提供商归因与回退](web-api.md#translate-provider-attribution-and-fallback)。

失败原因为清理后的类别（`network error`、`authentication failed`、`provider error (HTTP 502)` 等）——这些字段不出现 API 密钥、端点 URL、主机、路径或上游响应体。

`POST /api/ai/explain`、`POST /api/ai/interpret` 和 `POST /api/ai/optimize` 使用相同的提供商失败契约：其单次提供商调用受 `OXO_FLOW_AI_TIMEOUT_SECS` 限制（到期返回 `504 AI_TIMEOUT`），任何其他提供商失败返回路由的 `400` 错误及净化消息（指明提供商与归因类别）——绝不包含端点 URL 或上游响应体。

### POST /api/ai/explain {#post-apiaiexplain}

解释运行失败原因并建议修复。

```
Input:  { run_id, language?: "zh"|"en" }
Output: { summary, root_cause, fix_suggestion }
```

运行与 `/api/runs/{run_id}/diagnostics` 相同的确定性诊断引擎，然后补充人类可读解释。

### POST /api/ai/interpret {#post-apiaiinterpret}

解释运行结果（DEG、变异、QC 指标）。

```
Input:  { run_id, result_type: "deg"|"variants"|"qc" }
Output: { narrative, highlights, caveats, suggested_next }
```

始终包含注意事项和局限。**不能**替代生物学家判断。

### POST /api/ai/optimize {#post-apiaioptimize}

建议针对速度、成本或灵敏度的参数优化。

```
Input:  { pipeline_id, goal: "speed"|"cost"|"sensitivity" }
Output: { optimized_toml, changes, estimated: { time_saved, memory_reduction } }
```

`pipeline_id` 必须引用**已保存**流水线（`GET /api/pipelines` 条目的 ID）——不接受 `POST /api/ai/translate` 返回的未保存草稿 ID，并以 `NOT_FOUND` 失败。

## 提供商架构 {#provider-architecture}

AI 层使用基于枚举的分派系统：

```
caller's own provider → configured provider → env-discovered Claude →
env-discovered OpenAI → Ollama (only when OLLAMA_HOST is set)
```

OpenAI 家族协议是相互独立的提供方类型：`openai` 使用 Chat Completions，`openai-responses` 使用 Responses API（`/responses`），`claude` 使用 Anthropic Messages API（包括 Anthropic 兼容端点）。仅当配置的运行时尚不是 OpenAI 家族提供方时才追加环境发现的 OpenAI 候选——两者读取相同的 `OPENAI_API_KEY` / `OPENAI_BASE_URL` 变量，因此同一凭据绝不会被重试到另一种协议。

**回退链**：没有随附默认提供商。未显式配置时，提供商按环境凭据 → 配置文件 → 自动检测解析，无法解析时为 `disabled`。候选只有实际可用时才进入链——调用方提供商可用时入选，运行时提供商已配置时入选，Claude/OpenAI 仅当可从环境发现时入选，Ollama 仅在操作者通过 `OLLAMA_HOST` 选择启用时入选（它是唯一无需凭据的后端，若无条件纳入会把“未配置”变成注定失败的 localhost 连接尝试）。候选链为空时，请求以结构化 `AI_NOT_CONFIGURED` 错误快速失败。无可用密钥的非禁用逐用户行会把链压缩为空（不添加共享层级候选），因此该调用方返回 `AI_NOT_CONFIGURED`，而不是借用共享服务器密钥。所有候选均失败时，请求返回建议最匹配模板名的错误——没有 AI 就不会产出流水线。

**请求去重**：相同意图 + 相同数据特征 → 缓存结果，避免冗余 API 调用。缓存键是结构化的 `(user_id, intent, data_summary)` 元组（绝不是分隔符拼接字符串，字段内容无法伪造其他元组的键，缺失摘要也与字面值不同），且 AI 配置变更时会清空缓存：共享/运行时变更（设置保存、DB 恢复、平台配置层）清空全部条目，用户自己的配置变更清空该用户的条目（issue #1783），因此配置变更后绝不会继续提供变更前生成的流水线。

## 信任边界（硬约束） {#trust-boundary-hard-constraint}

AI 服务层具有：

| 操作 | 允许？ |
|---|---|
| 从数据库读取流水线 | ✅ |
| 调用确定性 API 端点 | ✅ |
| 生成 .oxoflow TOML 文本 | ✅ |
| 写入数据库 | ❌ |
| 派生进程 | ❌ |
| 删除文件 | ❌ |
| 直接修改流水线 | ❌ |
| 未经确认启动执行 | ❌ |

AI 服务为**零写入、零执行**。它只能提出变更建议，由确定性核心 API 在人类确认后实现。

## 配置 {#configuration}

```bash
# Set AI provider
export OXO_FLOW_AI_PROVIDER=claude    # claude | openai | openai-responses | deepseek | ollama
export OXO_FLOW_AI_API_KEY=sk-<YOUR-KEY>

# Or via API
POST /api/ai/config { "provider": "claude", "api_key": "..." }
GET  /api/ai/config  → { provider, model, api_url, is_configured }
POST /api/ai/test    → { success, message, provider, model }
```

## 非 AI 智能（确定性） {#non-ai-intelligence-deterministic}

以下函数看似 AI，实为 100% 基于规则且确定：

| 函数 | 方法 | 为何不是 AI |
|---|---|---|
| 文件格式检测 | 扩展名匹配（+ 双端命名） | 确定性 |
| 参考基因组发现 | 在固定搜索目录检查文件存在性 | 确定性 |
| 流水线模板匹配 | 关键词评分 | 可复现——用于提示词提示和失败建议 |
| 失败分类 | 错误模式 + 退出码 | 基于规则 |
| DAG 优化 | 拓扑排序 + 关键路径 | 数学问题 |
