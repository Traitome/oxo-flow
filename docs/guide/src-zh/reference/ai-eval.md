# 评估 AI 功能 {#evaluate-the-ai-features}





!!! info "中文翻译说明"
    本页由 coding agent 直接依据英文原文逐页翻译；命令、代码、路径和诊断标识符保持不变。如语义存在疑问，请以英文原文为准；欢迎提交术语或译文修正。

    [阅读英文原文](https://traitome.github.io/oxo-flow/latest/reference/ai-eval/)

oxo-flow 的 AI 界面（工具查询、`template --ai` 工作流生成和 `ai explain`）由仓库 `eval/` 目录中的自包含基准评估；`report --ai` 解释另有 `eval/interpretation/` 下的种子故障基准。`--ai-recover` 修复仅为原型级：已验证修复循环（原子补丁、`--resume-failed` 重跑、检查点 `repair_record`）及其 6/13 种子活动结果见愿景和 ROADMAP（阶段 12.3）。裁判是 oxo-flow 自身的新鲜知识库加自身验证器（`validate`、`lint`）——这是外部 MCQ 基准无法提供的闭环。

> 术语：**pass@1 / pass@k**、**fidelity** 和 **seed** 的定义见[术语表](glossary.md#benchmark-terms)；门禁判决中的诊断码列于[诊断代码](glossary.md#diagnostic-codes)。

## 三个层次 {#three-layers}

| 层次 | 评估内容 | 指标示例 |
|---|---|---|
| **工具** | 知识接地：AI 是否命名正确工具、正确版本，并拒绝假工具？ | `name_match`、`version_match`、`no_hallucination` |
| **规则** | 单步生成：正确工具、知识库中存在的固定版本、关键参数、规范化 I/O 声明、显式资源 | `tool_present`、`version_pinned`、`io_declared`、`resources_in_range` |
| **工作流** | 端到端生成：结构有效性、步骤/工具覆盖、DAG 边、重复试验的最终输出 | `validate_pass`、`lint_pass`、`step_coverage`、`edge_coverage` |

## 循环 {#the-loop}

```bash
# 1. Capture AI outputs for the approved gold rows
python3 eval/scripts/capture_tool.py --out outputs/tool_answers.csv --trials 5
python3 eval/scripts/capture_workflow.py workflow --out outputs/workflows --oxo-flow target/debug/oxo-flow --trials 5

# 2. Judge them
python3 eval/scripts/runner.py tool --captures outputs/tool_answers.csv
python3 eval/scripts/runner.py workflow --captures outputs/workflows --oxo-flow target/debug/oxo-flow
```

结果写入 `eval/results.csv`；每行是一次已判定试验，含各指标分数和 `overall` 均值。运行器还写入 `eval/results.items.csv`（逐项聚合，含 `pass@1` 和 `pass@k`）及 `eval/results.summary.json`（数据集摘要、95% bootstrap 置信区间、分类、捕获可用性和捕获清单）。

捕获清单记录 git SHA、gold/知识哈希、提供商/模型身份、采样设置、时间戳和逐试验元数据，使后续分析可审计、可复现。失败或缺失的捕获被排除在模型指标之外，并作为基础设施可用性报告，绝不静默记为零分。

### 可选的独立 AI 审阅 {#optional-independent-ai-review}

添加 `--ai-judge`，在确定性判定之后请求建议性的专家模型审阅：

```bash
AI_JUDGE_PROVIDER=openai \
AI_JUDGE_BASE_URL=https://example.endpoint/v1 \
AI_JUDGE_MODEL=chosen-judge-model \
AI_JUDGE_API_KEY=... \
python3 eval/scripts/runner.py workflow --captures outputs/workflows \
  --oxo-flow target/debug/oxo-flow --out eval/results-workflow.csv --ai-judge
```

切勿将 API 密钥作为 CLI 参数或提交到仓库。建议性审阅者返回四个 0–10 维度——科学正确性、完整性、引擎符合性和可用性——并附理由、置信度和主要风险。结果单独写入 `eval/results-workflow.ai_judge.csv` 和 `eval/results-workflow.ai_judge.summary.json`；绝不改变具有记录效力的确定性分数。审阅/API 失败保留为错误，因此失败的裁判无法伪造分数。

捕获采用与 oxo-flow 本身相同的提供商解析顺序：`OXO_FLOW_AI_PROVIDER`、通用 `OXO_FLOW_AI_*` 覆盖、提供商专用环境变量（Anthropic/OpenAI/DeepSeek/Ollama），然后 `~/.oxo-flow/ai_config.json`。这使基准捕获与真实 CLI/Web AI 界面保持一致，而非假定只有一种传输协议。建议性裁判使用独立 `AI_JUDGE_*` 配置，因此可以采用独立模型并替换，而不改变基准。

## Gold 集与人工审阅 {#gold-set-and-human-review}

Gold 答案位于 `eval/gold/*.csv`。`tool.csv` 从嵌入式知识库确定性生成（`python3 eval/scripts/gen_tool_csv.py`）；`workflow.csv` 可用 `python3 eval/scripts/build_workflow_gold.py` 重新生成（默认使用仓库内 CSV 路径）；`rule.csv` 和 `workflow.csv` 根据示例库和 [oxo-flow-community](https://github.com/oxo-flow-community) 工作流起草。每行均带指向一手来源的 `provenance_url`。

各行从 `review_status = draft` 开始，在审阅者接受（`approved` / `corrected`）前会被捕获和运行器**跳过**；没有可审阅行时测试体系快速失败，而非静默输出空报告。

> **基准完整性与验证状态：** 全部 257 个 gold 行通过 SHA-256 规范字段哈希与不可变审计证据账本（`eval/review/evidence.jsonl`）密码学绑定（`reviewer = wangshx`，2026-10-31，维护者监督下的 AI 辅助验证基线）。自动审阅者占位符（`*-automated`）被 CI 永久禁止。
> 独立双盲人工审阅和 PABAK 一致性报告仍是投稿前的既定要求。
> `python3 eval/scripts/verify_gold.py` 审计密码学账本一致性，`python3 eval/scripts/check_gold.py`（`make eval-lint`）在每次推送时守护一致性规则。完整方法和统计设计见 `eval/review/METHODOLOGY.md`。

工具层的确定性接地部分另由 CI 中的 `crates/oxo-flow-ai/tests/knowledge_grounding.rs` 守护——无需 API 密钥，每次推送均运行。

## Frontier 基准（跨路径质量/成本） {#frontier-benchmark-cross-path-qualitycost}

`eval/frontier/` 是互补、自包含的基准，测量**跨生成路径的质量/成本前沿**，而非单一路径上的 gold 集覆盖度。新活动默认意图集为 v2（`eval/frontier/intents-v2.json`），它修正了独立 2026-11-28 审计的 FLAWED / AMBIGUOUS / GATE-UNFAIR / DUPLICATE 发现；`eval/frontier/intents.json` 仍是历史活动使用的冻结 v1 样本。刻意模糊的意图（`"vague": true`）单独报告，并从层级聚合和主要配对检验中排除（另标注全单元敏感性分析）。它将分层意图集（简单 / 中等 / 困难）通过三个对应预注册匹配三臂消融的变体运行——`unconstrained`（A 臂：单次朴素提示，无工具、无知识注入；裸提示基线，非产品路径）、`syntax-only`（B 臂：完整 CLI 路径 `template --ai`，仅 TOML/DAG 语法 + 结构反馈）、`full-contract`（C 臂：相同路径加引擎阻断性 BioTypes、科学预检和 `deep_check` 契约发现反馈循环，由 `--ai-contract-feedback` 启用；建议性警告——D003/D004、建议性 TYPE-008/009/010 和运行类 SCI 建议——不反馈，issue #1445 L3c）——并用累积确定性层判定每个产物：(a) 三个静态门禁（`validate`、`dry-run`、`lint`；仅退出码），(b) 门禁加规范化命名工具保真度检查，(c) 门禁 + 保真度加 v2 方法守卫，拒绝声明的错误方法（审计发现的 WGBS 使用 `bwa`）。v2 样本以 (c) 层为主要结果；v3 样本增加 (d) 层（`gates_fidelity_method_steps_method_guard`），作为其主要结果。不使用 LLM 裁判，任何层级均不认证科学或执行正确性。B 臂与 C 臂的差异是引擎反馈开关，而非标签。

逐运行 token 用量来自 AI 会话归档（`syntax-only`/`full-contract` 变体）或提供商响应（`unconstrained` 变体），因此 {臂 × 模型} 矩阵的每个单元均报告门禁 pass@1、token、估算成本和墙钟时间。这是统一生成测试体系的证据基础（见[架构 → AI 子系统](architecture.md)），也是成本层级定尺依据。

```bash
python3 eval/frontier/run_eval.py --variants unconstrained,syntax-only,full-contract
```

完整方法、价格表配置和已知局限见 `eval/frontier/README.md`。

### 活动结果 {#campaign-results}

- v1 开发集（2026-11-28）：A 臂 `unconstrained` 0/108，B 臂 `syntax-only` 92/108，C 臂 `full-contract` 49/108；C 的失败源于一次提供商中断，且意图未留出（[报告](https://github.com/Traitome/oxo-flow/blob/main/docs/superpowers/audits/ai-synthesis-ablation-governed-2026-11-28.md)）。
- v2 开发集（2026-11-29/30）：(c) 层 A 0/99、B 72/99、C 71/99；B 对 C 精确 p = 1.0（[报告](https://github.com/Traitome/oxo-flow/blob/main/docs/superpowers/audits/ai-synthesis-ablation-v2-20261129-194255.md)）。
- v3 留出、三家提供商（2026-12-01/02，648 个单元）：(d) 层 A 0/198、B 89/198、C 74/198；无提供商级 B-C 对比显著（Holm），合并次要精确符号检验（预注册“提供商分层”名称的事后标签修正；等权分层）p = 0.0315，假定任务内近似独立，引擎臂失败主要由提供商基础设施导致，因此这些不是能力估计（[报告](https://github.com/Traitome/oxo-flow/blob/main/docs/superpowers/audits/ai-synthesis-ablation-v3-20261201-010115.md)、[稳定提供商计划](https://github.com/Traitome/oxo-flow/blob/main/eval/frontier/GOVERNED_CAMPAIGN_SYSTEMATIC_TEST_PLAN_2026-12-03.md)）。

### 累积裁判层：实测冗余与保留的守卫 {#cumulative-judge-layers-measured-redundancy-and-the-kept-guards}

v3 报告对合并指定单元（每臂 198 个）的累积分解展示了各层实际承担的区分工作（[报告 §3.5](https://github.com/Traitome/oxo-flow/blob/main/docs/superpowers/audits/ai-synthesis-ablation-v3-20261201-010115.md)）：

| 臂 | (a) 门禁 | (b) +保真度 | (c) +方法守卫 | (d) +方法步骤（主要） |
| :--- | :---: | :---: | :---: | :---: |
| A | 0 | 0 | 0 | 0 |
| B | 99 (50.0%) | 99 (50.0%) | 98 (49.5%) | 89 (45.0%) |
| C | 86 (43.4%) | 86 (43.4%) | 86 (43.4%) | 74 (37.4%) |

实测冗余直言如下：

- **(b) 层对每个臂均等于 (a) 层。** 每个通过门禁的引擎臂产物均已命名所有必需工具；v3 中保真度层阻断零个单元。
- **相对 (b) 层，方法守卫 (c) 恰好阻断 1 个 B 单元和 0 个 C 单元**；相对 (c) 层，方法步骤层 (d) 阻断 9 个 B 和 12 个 C 单元。
- **(d) 层是关键词文本代理。** 提及步骤关键词的注释或 `echo` 即可满足——`shell_only_skeleton` 阴性对照通过所有层，正是为了记录这一残余盲点。任何层级均不认证科学或执行正确性。

**决定：保留 (b) 和 (c) 层。** 它们几乎零成本（门禁已运行后的确定性文本检查），而且两次活动不足以支持删除廉价守卫。任何合并或移除决定都必须来自新数据——具体即下方预注册的执行验证次要结果，其执行数据集将为文本层提供可验证的真值。

**历史反例已修复，不应再作为当前案例引用。** 2026-11-28 审计中通过门禁的 `wgbs-bismark` 产物（BWA-mem 比对读段送入亚硫酸氢盐甲基化提取器）是针对 **v1** 意图集的发现，该版本未声明 `forbids`。v2 意图已重写，加入 `forbids: ["bwa"]` 和更丰富的 `requires` 列表，v3 留出集完全不含 WGBS 意图。v2/v3 裁判拒绝无效形态（由[阴性对照语料](https://github.com/Traitome/oxo-flow/blob/main/eval/frontier/negative_controls/)固定），因此将其作为现存反例引用会误述当前裁判。

**真正固定保证结果的是精选契约对照。** 上述各层判定生成产物；产品实际保证的结果更窄且完全确定——工作流可解析、通过 `validate`（结构加阻断性 BioType 检查），并通过计划期准入（未定义 `{config.<key>}` 引用和引擎保留占位符）。`eval/frontier/contract_controls/` 包含一个已知良好样本及每个具体失败类别各一个已知不良样本（语法 `PARSE`、类型 `TYPE-001`、计划准入 `E005`），判决从真实引擎二进制记录并提交；`test_contract_controls.py` 在有二进制时重跑两个界面，并在不可区分或漂移时失败，无需提供商调用。

**执行验证次要结果：已预注册，尚未执行。** 计划的下一层运行一个小型固定样本子集（微型合成输入、摘要固定的工具容器），判定生成工作流是否真正执行，以及声明产物是否以预期内容类别生成。其设计、成本上限、通过/失败标准和 ITT 处理已冻结在 [`eval/frontier/EXECUTION_LAYER_PREREGISTRATION.md`](https://github.com/Traitome/oxo-flow/blob/main/eval/frontier/EXECUTION_LAYER_PREREGISTRATION.md)；将在下次活动执行（绝不逐 PR），不会改写冻结的 v1/v2/v3 证据。
