# 愿景：可验证、AI 原生的科学工作流 {#vision-verifiable-ai-native-scientific-workflows}







!!! info "中文翻译说明"
    本页由 coding agent 直接依据英文原文逐页翻译；命令、代码、路径和诊断标识符保持不变。如语义存在疑问，请以英文原文为准；欢迎提交术语或译文修正。

    [阅读英文原文](https://traitome.github.io/oxo-flow/latest/vision/)

> **工作假设**——*面向可验证、AI 原生科学工作流的形式化生物学类型与自治自愈。*
>
> oxo-flow 的长期科学计划：让生物信息学流水线成为机器可检查的产物——AI 可以合成，引擎可以在计算前验证，证据系统可以在多年后复现。凡尚未交付的内容均带有明确、诚实的成熟度标签。

本页是项目科学方向的叙事来源。每项声明均锚定当前存在的事物（命令、诊断族、测试套件），或带有来自 [ROADMAP 第 12 阶段](https://github.com/Traitome/oxo-flow/blob/main/ROADMAP.md) 的明确成熟度标签。不应将本页任何内容视为同行评议的科学证据；文末引用的 bioRxiv 预印本尚未经过同行评议。

---

## 1. 问题：脚本驱动的流水线遇上 AI 生成的代码 {#1-the-problem-script-driven-pipelines-meet-ai-generated-code}

主流工作流引擎是为人工编写代码设计的。Snakemake 嵌入任意 Python；Nextflow 通过 Groovy channel 运算符传递数据（`.mix()`、`.combine()`、闭包）。这种表达力对人类作者是真实优势，但当作者变成模型时，它会变成负担：

- **图不可知。** 两个系统中的 DAG 都是脚本在运行时计算的结果。在首个任务启动前，无法完整验证依赖、资源需求或数据契约——因此 LLM 的幻觉表现为 400 号节点凌晨 3 点的失败，而非被拒绝的文件。
- **生成困难。** channel 运算符推理和图灵完备的嵌入代码让模型有机会编造死锁、竞态和非确定性连接，而这些只在运行时显现。
- **修复循环不透明。** 运行时失败表现为深层堆栈跟踪；两者均未提供结构化、机器可读的失败分类，供修复智能体确定性地处理。

| 维度 | Nextflow（Groovy DSL2） | Snakemake（嵌入 Python） | oxo-flow（声明式 TOML + Rust） |
|---|---|---|---|
| **LLM 生成难度** | 高——闭包和 channel 运算符，可能运行时死锁 | 中高——嵌入 Python、隐藏副作用 | 低——经 Schema 验证的键值数据、硬性语法边界 |
| **计算前静态验证** | 困难——图是 Groovy 在运行时求值的结果 | 困难——输入/输出集合需要执行 Python | 原生——任何任务启动前编译并检查静态 DAG（`validate` → `dry-run` → `lint`） |
| **机器可读失败契约** | 运行时堆栈跟踪 | Python traceback | 稳定的 `E`/`W`/`SCI-*`/`TYPE-*` 代码、每个门禁均有 `--json`、结构化 `{code, message, detail, suggestion}` 错误 |

该表是架构比较，不是基准。实测生成质量和成本见确定性的 `eval/frontier/` 测试体系。

重点并非说动态 DSL 不好——它们在自由形式的程序化逻辑方面仍无可匹敌，nf-core / Snakemake 生态积累的领域知识也是真实护城河，但我们会另行应对（见创新 3）。真正的重点是深思熟虑的赌注：**对于 AI 编写、队列规模的生产流水线，可验证性比表达力更重要**，而生态中缺乏围绕这一赌注设计的引擎。

## 2. 路径：从脚本驱动转向语义驱动 {#2-the-path-from-script-driven-to-semantic-driven}

三个动作将这一赌注转化为架构：

1. **收敛输入侧。** 人类（和智能体）不再手工维护流水线代码。自然语言和规范化协议进入 `oxo-flow template --ai` 或 Web copilot，经编排器运行共享的 `PipelineGenAgent`；输出在能够执行前必须通过引擎自身的 Schema/validate 门禁。生成结果经引擎验证，而非“请相信我”。
2. **标准化中间表示。** `.oxoflow` 文件不只是配置语法糖，而是流水线的确定性、受 Schema 门控的中间表示：静态 DAG、环境计划和证据记录都由这份纯声明式数据派生。一套 IR，四种界面（CLI、Web Studio、VS Code IDE、桌面端），零影子 API。
3. **提升输出侧。** 引擎而非用户承担正确性与韧性：DAG 边上的生物学类型契约、精选科学预检规则、结构化诊断、检查点/溯源证据，以及随研究议程成熟而引入的有界自治修复。

## 3. 四项方法学创新 {#3-four-methodological-innovations}

每项创新均陈述声明、当前交付内容和仍需的证据。成熟度标签遵循 ROADMAP 第 12 阶段。

### 3.1 BioTypes——DAG 边上的生物学语义 {#31-biotypes-biological-semantics-on-dag-edges}

**声明。** 路径文本匹配不是流水线正确性的合适基础。阶段间流动的文件应携带生物学契约——格式、排序顺序、索引伴随、参考版本、读组、可扩展属性——由编译器静态检查。

**当前已交付。** 可选 `[types.*]` 系统：由规则引用的命名契约，在 `oxo-flow validate` 和运行预检中检查。违规产生 `TYPE-001`–`TYPE-007` 诊断及修复提示。另有建议性的 `TYPE-008`/`TYPE-009`/`TYPE-010`，用于无法验证的边——例如由无类型生产者供输入的有类型使用方、构建不完整的配对，或类型配对但通道不匹配。修复属机械操作时，诊断会合成命令（例如向依赖坐标索引的使用方提供 queryname 排序 BAM 时使用 `samtools sort`，缺少伴随索引时使用 `samtools index`），并原样显示为诊断的 `coercion_rule` 字段和带标签的 `coercion:` 行。——*已实现；在 83 例冻结后预期拒绝集上开展受治理签署前测量，结果为 POSITIVE（签署前）（2026-11-27）：116 个封存案例（83 个预期拒绝 + 24 个编写对照 + 9 个既有示例库对照），33 个正确接受 / 0 个错误接受 / 83 个正确拒绝 / 0 个错误拒绝，精确 95% 上界 4.35% ≤ `τ_FA = 0.05`，代码 116/116。结果仅为静态 `validate` 验证面，且只有单臂——不是执行证据或生物学事实；局限于封存语料；**非确认性、未达发表标准**（PR-05 §2，修订 11）。独立再分析和 PR-05 C1 签署待定；提升为确认性结果需要 C1 批准处置；PR-05 须裁定对照下限和先导集不重叠的解释（[勘误](https://github.com/Traitome/oxo-flow/blob/main/docs/superpowers/audits/biotype-truthset-governed-erratum-2026-11-28.md)）。*

**退出证据。** 基于真实流水线代表性语料的误报分析；对受治理真值集的独立再分析及 PR-05 审阅者签署；有文献支持的规则审查（ROADMAP 阶段 12.2）。

### 3.2 自治自愈运行时 {#32-autonomous-self-healing-runtime}

**声明。** 长时间基因组计算因四类叠加原因失败——系统资源、数据缺陷、算法参数、生物学层面的意外。工作流引擎应跨这些层次诊断并施加*有界*修复，而不只是对 stderr 做模式匹配。

**当前已交付。** 31 个带稳定代码的领域诊断模式；在 `dry-run` 中执行的精选科学预检（`SCI-*`：如 VQSR 队列规模、BQSR known-sites、Mutect2 仅肿瘤陷阱）；带安全门控修复建议的 `--ai-recover` 诊断；独立的种子故障测试体系（`eval/interpretation/`），跨三个提供商对 `report --ai` 解释评分。——*诊断已实现；解释已测量；修复现在已在运行路径上运行经过验证的修复循环（`REPAIR_RERUN_SUCCEEDED`）。2026-11-29 在当前 main 上重新生成，记录 13 例活动中 6/13 已应用、6/13 已验证、6/13 成功重跑：包括 6/6 基础设施种子类别（3 个原始 infra 种子加 #1278 新增的 cpu_limit、ulimit、shared_library）、0/4 准入中止案例（自 #1265 起可修复，但该提供商/模型未产出可自动应用的补丁），以及 3 条无运行时故障的建议性 SCI 发现。原始证据存档于 `docs/superpowers/audits/data/applied-repair-campaign-2026-11-29.json`，如实陈述，未加隐藏。*

**退出证据。** 超越确定性模式的概率故障归因模型；在种子故障注入基准上通过成功重跑验证的应用修复；预注册分析。

### 3.3 通用生态转译器 {#33-universal-ecosystem-transpiler}

**声明。** 新引擎不能要求领域放弃 nf-core 模块和社区 Snakemake 规则；它必须能够摄入——而且翻译本身应成为分析产物（类型化、经审阅、可比较差异），而非有损的复制粘贴。

**当前已交付。** `oxo-flow import` 将确定性的 Nextflow DSL2 / Snakemake 子集翻译为 `.oxoflow`；文档化子集之外的每个构造都是硬错误，并指明构造名称。生成的工作流在写入前经过解析和静态验证。覆盖度仅为原型级——复杂 channel 逻辑和嵌入代码需要审阅及静态门禁（参见 [LIMITATIONS](https://github.com/Traitome/oxo-flow/blob/main/LIMITATIONS.md)）。——*原型。*

**退出证据。** 代表性语料覆盖、语义等价测试、不支持构造的报告、往返审阅（ROADMAP 阶段 12.3）。

### 3.4 加密溯源 {#34-cryptographic-provenance}

**声明。** 复现需要证据，而非时间戳惯例。运行身份应锚定于输出、配置和受保护输入的内容哈希。

**当前已交付。** `--provenance` 将声明输出的 SHA-256 校验和记录到检查点——两条执行路径均如此：本地执行器在任务完成时哈希，集群路径在每个任务结束时哈希。配置指纹、环境身份和 `protected_data_trees` 漂移审计会一并记录；`oxo-flow provenance verify --json` 审计记录的校验和，并由 Web API 消费（`GET /api/runs/{id}/provenance-verify`）。记录的校验和优先于 `mtime`，后者降级为有界回退。

**退出证据。** 区分浮点漂移与逻辑漂移的跨架构复现活动（x86 → ARM/RISC-V）——这是测量计划，不是代码功能。现已存在首个**受治理签署前**原生 x86_64 ↔ aarch64 活动（[报告](https://github.com/Traitome/oxo-flow/blob/main/docs/superpowers/audits/cross-arch-provenance-governed-2026-11-27.md)）：两个确定性工作流、八类共 24 个声明产物、一个固定的多架构 manifest-list 摘要、原生 `linux/amd64` 与原生 `linux/arm64`（无 qemu），以及一个排除在外的 `uname -m` 阴性对照。24/24 个产物 SHA-256 完全一致（100%，精确 95% CI [85.75%, 100%]）；按冻结规则，该类别为 **POSITIVE（签署前）**。事后有效单元敏感性分析（epic #1445 L2a；不改变冻结决策）将 24 个产物记为 2 个工作流 / 8 个类别：完全一致的精确 95% 下界在工作流级为 0.158、类别级为 0.631，均低于 `τ_ARCH = 0.80`，因此 POSITIVE 依赖预注册的产物级单元，区间描述的是此固定语料而非总体精度。声明局限于此语料和这些工具版本；**非确认性、未达发表标准**，PR-05 C4 独立签署（提升需 C4 批准处置）、独立复现、RISC-V、其他环境后端及工具版本不同的环境锁矩阵仍待完成。

## 4. 实证计划 {#4-the-empirical-program}

没有测量基础设施，方法学声明便一无是处：

- **生产部署。** 集群路径除 CI 外还由实际生产 Slurm 部署检验。在那里发现的崩溃重启、集群可观测性、派发顺序和 CPU 超额订阅故障模式均已在 `main` 上游修复，并附带回归测试。这是运行证据——不能替代受控基准；目前尚无实测吞吐、成本数据，也没有已完成的大规模队列活动。部署细节属于运行记录，不在本仓库范围内。
- **确定性 AI 评估。** `eval/frontier/`、`eval/gold/` 和 `eval/interpretation/` 以确定性检查和阴性对照对生成与解释质量评分；提供商支持的运行会在捕获清单中记录 git SHA、gold/知识哈希和每次试验元数据，使结果可审计。CI 门禁运行确定性测试体系和 gold 一致性检查，不调用付费提供商。一次预注册的 36 意图 × 3 臂 × 3 种子执行（2026-11-28，[`ai-synthesis-ablation-governed-2026-11-28.md`](https://github.com/Traitome/oxo-flow/blob/main/docs/superpowers/audits/ai-synthesis-ablation-governed-2026-11-28.md)）测得 A 臂 `unconstrained` 0/108、B 臂 `syntax-only` 92/108、C 臂 `full-contract` 49/108（ITT）；C 的全部 59 次失败均源于生成前一次连续的提供商传输中断，因此 ITT 结果 B > C 并非契约反馈效应。预注册的主要分析是精确 McNemar 加 Holm 校正（原始 B 对 C 精确 p = 1.6e-11，Holm 校正后 p < 1e-6；Edwards 敏感性分析原始 p = 9.0e-10）。门禁级符合方案子集为零结果（B 47/48 对 C 48/48），但会话级子集为 C 39/48 对 B 48/48（精确 p = 0.0039）：在匹配集中，建议性 D003/D004 警告被反馈为硬失败后，C 的 8 次门禁成功耗尽了纠正轮次预算；另有 1 次以传输错误结束（完整 108 单元的 A 臂有 9 次最大轮次耗尽）。C 的输入 token 成本约为 1.9 倍，输出 token 成本约为 2.1 倍，墙钟时间约为 1.8 倍。意图未留出，不作发表声明。一次独立事后审计（15 个指定 SOUND + 3 个模糊 SOUND、10 个 AMBIGUOUS、6 个 GATE-UNFAIR、1 个 FLAWED、1 个 DUPLICATE）以及一个通过门禁但科学上无效的 `wgbs-bismark` bwa-mem → `bismark_methylation_extractor` 反例表明，门禁通过代表结构有效，而非科学正确。修正后的 v2 意图集（`eval/frontier/intents-v2.json`，相同 36 个 ID/层级/领域）修复这 18 项发现，使 `requires` 与意图文本一致，并作为新活动的默认集；上述 2026-11-28 结果仍是 v1 开发集执行。
- **受控基准活动。** 发表级声明所需的其余退出证据（留出意图、多个种子/模型/提供商、运行级成本/失败数据、人因研究）见 ROADMAP 阶段 12.4。匹配的三臂合成消融现已作为开发意图集上的预注册执行完成（2026-11-28），但 C 臂受提供商中断混杂，且意图未留出。v3 留出多提供商执行已于 2026-12-02 完成（648 个单元；A 臂 0/198、B 臂 89/198、C 臂 74/198；各提供商精确 p = 0.1460 / 0.4545 / 0.3018，Holm 校正后不显著；合并次要分析 p = 0.0315；引擎臂失败主要由提供商基础设施导致，因此这些不是能力估计——见 [v3 报告](https://github.com/Traitome/oxo-flow/blob/main/docs/superpowers/audits/ai-synthesis-ablation-v3-20261201-010115.md)）。因此，剩余工作是在稳定提供商上重跑，并开展人因研究。生产部署是未来预注册可扩展性活动的预期载体。

## 5. 验证快照（2026-11-26） {#5-verification-snapshot-2026-11-26}

2026-11-26，在审计链合并 `dedc1121`（新增 `audit` 子命令及其两个端点）、元数据契约合并和 Kubernetes 镜像渲染合并之后，针对 `main@99bb8b56` 重新核对了本页定量声明；#1096 后重新验证了集群 `--provenance` 行为（`main@3406208f`）；机制级声明首次于 2026-11-17 针对 `main@55dddf3c` 核对。具有机器可读来源的数值声明由 `make claims-check` 对照 [`docs/claims.json`](https://github.com/Traitome/oxo-flow/blob/main/docs/claims.json) 强制执行，因此此快照不会静默漂移：

- 41 个 CLI 子命令；`GET /api/openapi.json` 提供 104 条 OpenAPI 路径 / 120 个操作（默认构建、非 HPC 模式）。
- 31 个内置诊断模式；生物学类型契约在刻意不匹配的工作流上触发（`TYPE-001`–`TYPE-003` 已实时观察，`TYPE-004`–`TYPE-010` 由单元测试覆盖；`TYPE-008`/`TYPE-009`/`TYPE-010` 为无法验证边的建议性代码）。
- Linux 主机上 62 个预构建集群与重入集成测试通过，无忽略测试：
  42 个集群测试（`cluster_backend` 11、`cluster_run_profile` 21、
  `cluster_submit` 9、`web_cluster_key_exposure` 1）加 20 个重入测试
  （`reentry_cohort_replay` 2、`reentry_crash_matrix` 9、`reentry_integration`
  9）。
- 已在模拟 Slurm 的 Linux 主机上实测实时 `[engine] dispatch_order`（本地执行）、感知运行的 `cluster status --json` / `cluster logs`、中断规则重新排队、`provenance verify` 和严格占位符门禁。

任何与文档声明矛盾的检查均视为文档缺陷，并在本页和命令参考中修正。

## 6. 我们不宣称什么 {#6-what-we-do-not-claim}

以下是诚信宪章，让上述内容值得信赖：

- 不作同行评议声明；本页引用 bioRxiv 预印本，但没有期刊接收、独立复现或达期刊标准的产物包（ROADMAP 阶段 12.4：*计划中 / 受阻*）。
- 类型契约检测声明状态不匹配；不证明生物学正确性。
- 溯源锚定可复现性证据；不保证所有工具和硬件逐位复现。
- 修复建议在经独立成功重跑验证前均属实验性——在扩大的 13 例种子故障注入活动中，循环仅对 6/13 案例端到端闭合（2026-11-29 在当前 main 上使用操作方 DeepSeek 端点重新运行/生成，而非历史 GLM 运行；基础设施类别为 6/6：3 个原始 infra 故障加 #1278 新增的 3 个留出类别；#1265 使准入中止案例可修复后，0/4 获得自动应用补丁；3 条 SCI 发现为建议性——原始证据存档于 `docs/superpowers/audits/data/applied-repair-campaign-2026-11-29.json`）。
- PostgreSQL 存储对等性、云批次执行器和租户隔离均带明确的未证实/原型标签（ROADMAP 阶段 12.1）。租户隔离标签现已按维度而非整体标注：环境白名单和 CPU/内存/进程 rlimit 在每个 Web 生成运行上强制执行（Linux 上可用时使用 rlimit）。在 Linux 5.13+ 上，通过可选内核 Landlock 沙箱（`OXO_FLOW_WEB_SANDBOX=landlock`），文件系统隔离由内核强制执行（内核 6.7+ 拒绝 TCP）；这些强制执行维度已通过真实生成路径进行对抗测试（`rb01_sandbox_adversarial.rs`）。独立的可选逐运行用户 + PID 命名空间模式（`OXO_FLOW_WEB_ISOLATION=userns`，Linux）隐藏主机进程，并阻止运行到主机及跨租户信号。这个边界是单向的——主机侧信号仍可送达运行，取消功能正依赖此机制；其维度也已通过同一生成路径进行对抗测试（`rb01_userns_adversarial.rs`，实测证据见 `docs/superpowers/audits/userns-isolation-2026-11-27.md`）。第三种原型模式（`OXO_FLOW_WEB_ISOLATION=cgroupv2-uid`，issue #1520 OPT-20，安全审查待定）在显式根服务器契约下组合逐运行 cgroup、逐运行专用 uid，以及工作目录/tmpdir 限制（`rb01_cgroup_uid_adversarial.rs`）；UDP/ICMP、每租户容器，以及操作方关闭所有模式时的边界本身均未强制执行——Web API 参考中的残余矩阵是事实来源。

## 引用 {#citing}

> **Shixiang Wang**, *oxo-flow: compiled, memory-safe bioinformatics workflow orchestration*, bioRxiv, 2026, [https://doi.org/10.64898/2026.06.11.731578](https://doi.org/10.64898/2026.06.11.731578)
