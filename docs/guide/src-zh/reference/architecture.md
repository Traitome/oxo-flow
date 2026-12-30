# 系统架构 {#system-architecture}

!!! info "中文翻译说明"
    本页由 coding agent 直接依据英文原文逐页翻译；命令、代码、路径和诊断标识符保持不变。如语义存在疑问，请以英文原文为准；欢迎提交术语或译文修正。

    [阅读英文原文](https://oxo-flow-docs.invalid/latest/reference/architecture/)

oxo-flow 是 Rust 原生的生信流水线引擎。工作流只需在 TOML `.oxoflow` 文件中声明一次，即会在任何计算开始前编译为有向无环图。引擎跨样本、实验配对和工具参数扇出规则，在声明的软件环境中施加显式资源限制执行每一步，检查点记录每个结果以支持精确恢复，并通过三个入口暴露同一引擎：CLI、带浏览器工作区的 Web 服务端，以及以确定性核心 API 为依据的 AI 助手层。

本页是架构地图：crate 如何划分、引擎如何分层、工作流如何从文件走到最终报告。内容自上而下，每层都链接到专门参考页。

---

## 设计支柱 {#design-pillars}

六项承诺塑造所有子系统：

1. **唯一声明式事实源。** `.oxoflow` TOML 文件完整描述工作流：步骤、通配符、环境、资源和门禁。有意义的信息不会只存在于脚本或 UI 状态中。
2. **先完整规划，再执行。** 通配符展开、DAG 构建、环检测和目标选择都在首个作业启动前完成。能静态决定的内容全部静态决定。
3. **每规则隔离环境。** 每个规则指定软件环境（conda、docker 等）；引擎解析、构建、缓存并封装环境，减少步骤间的工具版本泄漏。这不是完整的主机、凭据或租户安全边界。
4. **资源是一等约束。** 每个规则声明线程、内存和自定义 `[resource_groups]` 资源池；本地调度器通过等待而非超额订阅来执行。集群后端将声明映射为调度器指令，但 GPU 覆盖因后端而异（尤其 GCP Batch 和 Tencent Batch 不映射，LSF 仅映射 `resources.gpu`）——[执行后端](execution-backends.md#gpu-mapping)参考具有权威性。只有运行启用容量级资源池（`--max-gpus` / `OXO_FLOW_MAX_GPUS`）时，GPU 才是本地约束；否则仅为元数据——见工作流格式参考。
5. **天生可恢复。** 检查点记录执行事实（每规则状态、通配符域、耗时）；恢复时重放检查点，只重跑可证明发生变化的任务。
6. **可观测且 AI 原生。** stdout 提供机器可读状态/图/JSON，stderr 提供人类日志；AI 层只通过确定性引擎 API 解释和编辑工作流。

---

## 系统上下文 {#system-context}

oxo-flow 位于定义分析的人与运行分析的机器之间。一个引擎、三个交互界面、完全外置的执行基底。

```mermaid
flowchart LR
    subgraph actors["Actors"]
        bio["Bioinformatician<br/>(terminal)"]
        webuser["Analyst<br/>(browser)"]
        agent["AI assistant<br/>(LLM agent)"]
    end

    subgraph surfaces["oxo-flow surfaces"]
        cli["oxo-flow CLI<br/>41 subcommands"]
        web["Web server<br/>axum + REST + SSE"]
        ai["AI layer<br/>orchestrator + tools"]
    end

    subgraph world["Execution substrate"]
        fs["Working directory<br/>inputs / outputs / logs"]
        env["Environment engines<br/>conda · mamba · pixi<br/>docker · singularity<br/>venv · modules · system"]
        hpc["HPC schedulers<br/>SLURM · PBS · SGE · LSF<br/>k8s · AWS Batch · GCP Batch · Tencent Batch"]
        obj["Object storage<br/>S3 · GCS · Azure (opt-in)"]
        llm["LLM providers<br/>DeepSeek · Claude<br/>OpenAI Chat · OpenAI Responses · Ollama"]
        git["Git remotes<br/>workflow repositories"]
    end

    bio --> cli
    webuser --> web
    cli -- "serve --open launches the server" --> web
    agent --> ai
    cli --> ai

    cli --> fs
    web --> fs
    cli --> env
    web --> env
    cli --> hpc
    cli --> obj
    web --> obj
    cli --> git
    web --> git
    ai --> llm
```

三个界面都很薄：解析意图、调用引擎、渲染结果。所有语义都位于一个核心库中，因此同一工作流在终端、浏览器和 AI 会话中的行为一致。

---

## 工作区拓扑 {#workspace-topology}

oxo-flow 是 Cargo 工作区。依赖方向严格且无环——`oxo-flow-ai` 刻意独立，使 AI 层可以单独编译、授权和审计。

| Crate | 类型 | 依赖 | 职责 |
|---|---|---|---|
| `oxo-flow-core` | 库 | — | 引擎：工作流模型、展开、DAG、执行、检查点、环境、存储、报告 |
| `oxo-flow-ai` | 库 | — | AI 伴侣：提供方抽象、代理编排、内嵌知识库、工具/技能系统 |
| `oxo-flow-web` | 库 + 二进制（`oxo-flow-web`） | core、ai | REST/SSE 服务端：10 个领域、存储后端、SSE 广播、OpenAPI |
| `oxo-flow-cli` | 二进制 | core、ai、web | 面向用户的 `oxo-flow`：41 个子命令、运行循环、人类可读渲染 |
| `oxo-flow-desktop` | 二进制（排除在工作区外） | web | 嵌入式服务端外的原生桌面壳（wry + tao）；单独 cargo 调用构建，由 `scripts/bump-version.sh` 保持版本同步 |

```mermaid
flowchart TB
    subgraph binary["Binary"]
        CLI["oxo-flow-cli<br/>(crate oxo-flow-cli)"]
    end
    subgraph servers["Server libraries"]
        WEB["oxo-flow-web<br/>REST · SSE · OpenAPI"]
    end
    subgraph libs["Standalone libraries"]
        CORE["oxo-flow-core<br/>the engine"]
        AI["oxo-flow-ai<br/>providers · knowledge · tools"]
    end
    FE["frontend/<br/>React 19 + Vite SPA"]

    CLI --> CORE
    CLI --> AI
    CLI --> WEB
    WEB --> CORE
    WEB --> AI
    FE -- "HTTP + SSE" --> WEB
```

AI crate 从不导入引擎。AI 需要引擎事实（工作流规则、DAG、dry-run 预览）时，由 CLI 和 Web crate 以数据形式传入（见 [AI 子系统](#ai-subsystem)）。

---

## 核心引擎：分层模型 {#the-core-engine-layered-model}

`oxo-flow-core` 组织为五层。依赖向下：执行层了解规划层输出，反之则不行。

```mermaid
flowchart TB
    subgraph L1["L1 · Interfaces"]
        direction LR
        cmd["CLI commands<br/>run · resume · dry-run<br/>validate · graph · …"]
        api["Web domain handlers<br/>HTTP adapters"]
    end

    subgraph L2["L2 · Workflow definition"]
        direction LR
        model["config/<br/>parse · model<br/>expand · samples"]
        rulem["rule.rs<br/>Rule · EnvironmentSpec<br/>Transform · Resources"]
    end

    subgraph L3["L3 · Planning"]
        direction LR
        dagm["dag.rs<br/>build · infer · order"]
        plan["readiness · deep_check<br/>scientific_preflight<br/>config_impact"]
    end

    subgraph L4["L4 · Execution"]
        direction LR
        sched["scheduler.rs<br/>ResourcePool"]
        exec["executor/<br/>process · checkpoint<br/>staging · rss · timeout"]
        drv["backend/<br/>BackendDriver"]
    end

    subgraph L5["L5 · Platform services"]
        direction LR
        envm["environment.rs<br/>8 backends"]
        storm["storage/<br/>local · s3 · gcs<br/>azure (opt-in)"]
        clum["cluster.rs<br/>8 backends: SLURM · PBS · SGE · LSF<br/>k8s · AWS Batch · GCP Batch · Tencent Batch"]
        misc["report · container<br/>webhook · git · format"]
    end

    L1 --> L2
    L2 --> L3
    L3 --> L4
    L4 --> L5
```

### 第 1 层——接口 {#layer-1-interfaces}

| 模块 | 职责 |
|---|---|
| CLI 命令 | `run` · `resume` · `dry-run` · `validate` · `graph` · …——仅参数解析和展示，无引擎逻辑 |
| Web 领域处理器 | 对 CLI 调用的相同引擎入口的 HTTP 适配器 |

### 第 2 层——工作流定义 {#layer-2-workflow-definition}

| 模块 | 职责 |
|---|---|
| `config/` | `.oxoflow` TOML → `WorkflowConfig`：解析、默认值、include 组合、样本表、通配符展开、引用解析 |
| `rule.rs` | 规则记录：输入/输出（列表、映射、目录模式）、shell/script、`when` 门禁、`[[transform]]` split→map→combine、`EnvironmentSpec`、`Resources` |
| `wildcard.rs` | 模式语法（`{sample}`、`{values.name}`、`{config.x}`、`{meta.col}`）、模式→正则编译、发现遍历、笛卡尔组合 |
| `references.rs` | 针对已知数据库解析 `@reference` |
| `deep_check.rs` | 超出 `validate` 的静态一致性检查（D001–D006 码） |
| `config_impact.rs` | 配置键→规则引用图；指纹决定精确检查点失效 |

### 第 3 层——规划 {#layer-3-planning}

| 模块 | 职责 |
|---|---|
| `dag.rs` | `WorkflowDag`：输出→生产者注册（含 `output_pattern`）、精确字符串 + 尽力推断（glob、目录、模板正则）、拓扑序、并行组、环检测 |
| `readiness.rs` | 每样本就绪归属：规则实例属于哪些样本 |
| `scientific_preflight.rs` | 确定性、有证据的检查（GATK 最佳实践等），在设计会*科学上*失败时于数小时计算前捕获 |
| `config_impact.rs` | 配置编辑会使哪些内容失效，精确判定 |

### 第 4 层——执行 {#layer-4-execution}

| 模块 | 职责 |
|---|---|
| `scheduler.rs` | 就绪集计算与 `dispatch_order` 决胜（默认名称升序）；ResourcePool 记账——有效优先级 + 老化由 CLI 运行循环应用 |
| `executor/process.rs` | 作业执行：每次运行独立进程组（`pgid`）、超时、取消 |
| `executor/checkpoint.rs` | `CheckpointState`：每规则状态、通配符域、耗时——恢复事实 |
| `executor/staging.rs`、`content_cache.rs` | 输入暂存；已完成工作的内容寻址缓存 |
| `executor/rss.rs` | 每作业峰值 RSS 采样（运行报告中呈现） |
| `executor/workdir_lock.rs`、`env_create_lock.rs` | 并发守卫：每工作目录一个写入者；无并发环境构建 |
| `executor/output_invalidation.rs` | 对照检查点评估输出新鲜度 |
| `reentry.rs` | 检查点重入：从模板重新展开计划，与记录状态合并 |
| `backend/` | `BackendDriver` 通过 `ExecutorBackend` 执行 `ScheduledPlan`——本地执行器和集群提交产生相同 `JobRecord` 流 |

### 第 5 层——平台服务 {#layer-5-platform-services}

| 模块 | 职责 |
|---|---|
| `environment.rs` | 8 种环境后端 trait + 解析器；内容哈希环境命名；安装状态缓存 |
| `storage/` | 暂存与远程存储：统一 trait 后的 `local`、`s3`、`gcs`（特性门控）、`azure`（可选 `azure-storage` 特性） |
| `cluster.rs` | SLURM / PBS / SGE / LSF 作业脚本生成及环境封装 |
| `container.rs` | Dockerfile / Singularity 定义生成 |
| `report.rs`、`report_metrics/` | HTML + JSON 运行报告；每规则指标区 |
| `webhook.rs` | `workflow_started` / `completed` / `failed` 通知 |
| `git.rs` | 工作流仓库 clone/pull，镜像回退；git ref 作为版本 |
| `software_versions.rs` | 为可复现性声明捕获工具版本 |
| `result.rs` | 结果注册表 |
| `format.rs` | 输出格式化 |
| `plugin.rs` | 插件钩子 |
| `stage.rs` | 地铁图式阶段推断 |

---

## 工作流生命周期 {#workflow-lifecycle}

工作流配置是普通 struct——引擎运行路径绝不执行未验证工作流，但没有编译期类型状态强制转换，struct 本身也无状态字段。生命周期阶段在运行时以状态值跟踪（单规则使用执行器 `JobStatus` 枚举）：

```mermaid
stateDiagram-v2
    [*] --> Parsed: parse the .oxoflow TOML
    Parsed --> Validated: validate — schema, unknown keys, rule references, cycles
    Validated --> Ready: prepare — defaults, environments, includes
    Ready --> Expanded: expand wildcards, fan out, bake gates
    Expanded --> Executed: run loop — scheduler + executor
    Expanded --> Expanded: runtime output_pattern fan-out
    Executed --> [*]: report + checkpoint
```

该设计带来两个性质：

- **验证不可省略。** `Ready` 工作流已通过全部静态检查；运行循环不会重新验证。
- **重新展开是安全的。** 首次展开保留模板（`rule_templates`），检查点重入从原始定义重新展开并与记录状态合并。

---

## 展开引擎 {#the-expansion-engine}

展开将声明式工作流变为具体实例，也是引擎最有主见的设计：**所有扇出维度均须声明，绝不意外发现。**

规则可沿四个维度扇出：

| 维度 | 来源 | 声明方式 | 扇出时机 |
|---|---|---|---|
| 样本组 | `[[sample_groups]]` / 样本表 | `{sample}`、`{group}`、元数据列 | 计划期 |
| 实验配对 | `[[pairs]]` | `{pair_id}`、`{experiment}`、`{control}`、配对元数据 | 计划期 |
| 参数值 | `[[values]]` / `values_from` | `{name}` 或 `{values.name}`——用于输入、输出、shell、`when`、`expand_inputs`，**或 `output_pattern`** | 计划期 |
| 运行时输出 | `output_pattern` | 上述表均未绑定的新 `{wildcards}` | 生产者完成后 |

```mermaid
flowchart TB
    tmpl["Rule template"] --> scan{"Trigger scan:<br/>which dimensions bind?"}

    scan -- "sample / pair / values<br/>wildcards bound" --> static["Plan-time fan-out"]
    scan -- "fresh wildcards<br/>(output_pattern only)" --> defer["Defer whole rule<br/>(pending consumers)"]

    static --> cart["Cartesian product<br/>constraints filtered<br/>when-gates evaluated<br/>& baked per instance"]
    cart --> inst["Concrete instances<br/>expansion_samples / _values / _pairs<br/>recorded for attribution"]

    defer --> wait["Wait for producer<br/>instances to complete"]
    wait --> disc["Runtime discovery:<br/>scan baked pattern on disk<br/>merge producer bindings"]
    disc --> union["Domain union per template<br/>(dedup by combo key,<br/>persisted to checkpoint)"]
    union --> instantiate["Instantiate consumers:<br/>per domain combo × own values<br/>expand_inputs materialized"]
    instantiate --> rebuild["DAG rebuilt,<br/>instances join the plan"]

    inst --> dag["Plan DAG"]
    rebuild --> dag
```

引擎在此强制保证：

- **已绑定通配符绝不保持字面。** 表绑定的通配符烘焙进每个实例；无任何绑定的通配符要么是新 output_pattern 通配符（延迟），要么触发计划期警告。
- **新通配符只有一个生产者。** 裸重声明是验证错误；链式使用方-生产者合法。
- **每实例 `when` 门禁在计划期求值**（幸存者烘焙 `wildcard.*` / `{meta.*}`），因此计划实例集等于执行实例集——无幻影作业。
- **运行时扇出幂等。** 发现的域在使用方实例化前持久化；恢复时重放，无需重跑生产者。

---

## 执行流水线 {#execution-pipeline}

`run` 在引擎中的路径如下（`resume` 在检查点恢复处汇入）：

```mermaid
sequenceDiagram
    autonumber
    participant U as User
    participant C as CLI run loop
    participant E as Expansion
    participant D as Plan DAG
    participant S as Scheduler
    participant X as Executor
    participant V as Environment
    participant K as Checkpoint

    U->>C: oxo-flow run wf.oxoflow -j 8
    C->>E: parse → validate → expand_wildcards
    E-->>C: concrete rule instances
    C->>D: WorkflowDag::from_config
    D-->>C: topological execution order
    C->>K: restore checkpoint (resume) / init

    loop until plan drains
        C->>S: ready set (deps satisfied)
        S->>S: priority order · resource wait/reserve
        S->>X: spawn job (own process group)
        X->>V: resolve → setup? → wrap command
        V-->>X: wrapped command
        X->>X: run · monitor · timeout · peak-RSS
        X->>K: persist status + provenance
        X-->>C: JobRecord

        alt producer with output_pattern finished
            C->>C: discover files → domain union
            C->>E: instantiate deferred consumers
            C->>D: rebuild DAG, append to order
        end
    end

    C->>K: finalize checkpoint
    C-->>U: summary · report · webhook
```

前向安全性——新实例加入已在运行的计划——来自完成顺序而非 DAG 拓扑：只有每个生产者实例都成功后，运行时域的使用方才创建，并且恰好在检查点重入插入重放规则的位置加入计划。

---

## 调度与资源 {#scheduling-resources}

调度器绝不超额订阅。作业需求无法满足时等待；资源组需求超过声明容量时快速失败并指出冲突。（线程/内存超过机器总容量时，钳制为整个资源池预留——声明值视为工具上限，规则单独运行。）

```mermaid
flowchart LR
    ready["Ready set<br/>(priority ↓, name ↑)"] --> check{"ResourcePool:<br/>threads + memory<br/>+ optional GPU capacity<br/>available?"}
    check -- yes --> reserve["Reserve"]
    check -- "no, but satisfiable later" --> wait["Queue & wait<br/>(holder diagnostics,<br/>FIFO-gated queue)"]
    wait --> check
    check -- "impossible request<br/>(group above declared capacity)" --> fastfail["Fail fast:<br/>ResourceGroupExhausted<br/>names the rule"]
    reserve --> run["Execute job"]
    run --> release["Release resources<br/>(success · failure · timeout · cancel)"]
    release --> ready
```

资源是声明式的（`threads`、`memory`、自定义 `[resource_groups]` 池），逐作业强制执行。多数集群后端将 GPU 声明映射为调度指令——具体差异（GCP Batch 和 Tencent Batch 不映射 GPU；LSF 仅映射 `resources.gpu`）见[执行后端](execution-backends.md#gpu-mapping)参考。本地路径默认仅元数据；`--max-gpus N` / `OXO_FLOW_MAX_GPUS=N` 启用容量级 GPU 池（需求为 `max(resources.gpu, resources.gpu_spec.count)`，预留为 `min(demand, N)`，超容量规则单独运行）。未启用时资源池不跟踪 GPU 容量。

`threads <= 1` 是文档约定的“未设置”哨兵，每次运行时读取都经 `effective_threads()` / `effective_memory()`，使默认值、profile 和集群 profile 确定性组合。

---

## 检查点与恢复 {#checkpoint-resume}

检查点即执行事实——运行循环绝不只信任文件系统。规则状态、发现的通配符域、每规则耗时和输入清单保存在同一 JSON 文档，先持久化，恢复时重放。

```mermaid
stateDiagram-v2
    [*] --> Pending
    Pending --> Running: deps satisfied, resources reserved
    Running --> Success: exit 0, outputs verified
    Running --> Failed: nonzero exit, residual placeholder, missing declared output
    Failed --> Running: resume retries
    Pending --> Skipped: upstream when-gate false or target pruned
    Running --> TimedOut: timeout, process subtree killed (exit 124)
    Running --> Cancelled: run aborted, e.g. fail-fast sibling killed or when-gate interrupted
    Success --> Invalidated: input mtime/content change, config edit, workflow ref change
    Invalidated --> Running: re-expansion re-runs only the invalid set
    Success --> [*]
```

失效判定精确而非保守：

- **内容寻址缓存键**哈希相关输入，因此仅 touch 但内容相同的输入不会重新触发工作。
- **`config_impact` 指纹**将配置编辑精确映射到引用变更键的规则。
- **输入清单**记录每个消费文件的路径 + 大小 + mtime；检查点重入重新验证。
- **发现的域被重放**——运行时扇出的使用方重新实例化，无需重跑生产者。

---

## 环境子系统 {#environment-subsystem}

每个规则指定环境；引擎将软件来源视为工作流一部分，而非机器属性。一个 trait、八个后端、一个缓存。

```mermaid
classDiagram
    class EnvironmentBackend {
        <<trait>>
        +name() &str
        +is_available() bool
        +wrap_command(command, spec, resources, workdir) Result~String~
        +setup_command(spec) Result~String~
        +teardown_command(spec) Result~Option~String~~
        +verify_command(spec) Result~Option~String~~
        +cache_key(spec) String
    }
    class Conda
    class Mamba
    class Pixi
    class Docker
    class Singularity
    class Venv
    class Modules
    class System
    EnvironmentBackend <|.. Conda
    EnvironmentBackend <|.. Mamba
    EnvironmentBackend <|.. Pixi
    EnvironmentBackend <|.. Docker
    EnvironmentBackend <|.. Singularity
    EnvironmentBackend <|.. Venv
    EnvironmentBackend <|.. Modules
    EnvironmentBackend <|.. System
```

解析优先级：规则 `env_group`（命名的 `[env_groups]` 条目）→ 规则 `environment` → `[defaults].environment`。每个环境的安装过程加锁（并发首次使用不会竞争构建），文件型规格的环境名称按内容哈希（编辑后构建新环境，不静默复用陈旧环境），安装状态缓存并持久化，后续运行直接进入命令封装。

---

## Web 平台 {#web-platform}

Web crate 是**领域驱动模块化单体**：十个业务领域位于同一 axum 路由后，HTTP 限于每个领域边缘。

```mermaid
flowchart LR
    spa["React SPA<br/>(frontend/)"] -- "REST + SSE" --> router["axum router<br/>server.rs"]

    subgraph domains["Domains (handlers → service → core)"]
        direction TB
        wf["workflow"]
        exe["execution · diagnostics"]
        dage["dag (edit + undo)"]
        aim["ai · chat"]
        rest["auth · collaboration<br/>clusters · observability"]
        wes["ga4gh (WES 1.1.0)"]
    end

    router --> domains
    domains --> core["oxo-flow-core"]
    domains --> store["StorageBackend<br/>SQLite (default)<br/>PostgreSQL (feature)"]
    domains -- "events" --> sse["SSE bus<br/>run_completed · run_failed"]
    sse -- "live updates" --> spa
    domains --> openapi["OpenAPI spec<br/>(generated, drift-gated)"]
```

关键原则：

- 每个领域的 `service.rs` **零 HTTP 依赖**——对核心类型操作的纯 Rust 函数；`handlers.rs` 仅解析请求和序列化响应。
- **依赖方向：** `handlers.rs → service.rs → oxo_flow_core`。AI 领域调用其他领域的服务，绝不调用其处理器。
- 实时状态通过 SSE 总线（`run_completed`、`run_failed`、执行事件）到达 SPA，而非轮询。
- OpenAPI schema 从代码生成，CI 对漂移设门禁——已发布 API 契约不会静默腐化。

---

## AI 子系统 {#ai-subsystem}

`oxo-flow-ai` 是独立库（不依赖引擎），包含三个活动部分：提供方、代理循环、内嵌知识库。CLI 和 Web crate 作为适配器，将引擎事实作为数据交给 AI 层。

```mermaid
flowchart TB
    subgraph providers["Providers"]
        direction LR
        deepseek["DeepSeek"]
        claude["Claude"]
        oai["OpenAI-compatible<br/>(Groq · Azure · …)"]
        oairesp["OpenAI Responses<br/>(/responses)"]
        ollama["Ollama (local)"]
        noop["Noop / scripted<br/>(deterministic replay)"]
    end

    orchestrator["Agent orchestrator<br/>tool-call loop · context compression<br/>repair on malformed calls"]

    subgraph knowledge["Embedded knowledge bases"]
        direction LR
        bio["Bioconda tools<br/>bio.tools overlay"]
        nf["nf-core modules<br/>commercial tools"]
        edam["EDAM terms<br/>pipeline graph"]
        skills["bioSkills<br/>skill graph docs"]
    end

    tools["Builtin tools<br/>grounded on engine output:<br/>validate · dry-run · explain"]
    mcp["MCP bridge<br/>(external tool servers)"]

    providers --> orchestrator
    orchestrator --> tools
    orchestrator -- "retrieval" --> knowledge
    orchestrator --> mcp
```

设计不变量：

- **有依据，非创作。** 每个面向引擎的结论（验证判决、DAG 事实、dry-run 预览）来自确定性核心 API；模型撰写文字和提案，引擎计算事实。
- **确定性重放。** 会话记录工具调用；`scripted` 提供方为测试和评估离线重放。
- **技能显式激活。** 提示词注入包只有在 `[ai]` skills 中声明才激活——可发现、可审计、有版本。
- **知识有版本。** 内嵌语料由 CI 生成器再生，每月 1 日和 16 日执行新鲜度门禁。

### 统一生成框架 {#unified-generation-harness}

所有将自然语言意图转为 `.oxoflow` 流水线的界面——CLI `template --ai`、`POST /api/ai/translate`（JSON 和 SSE）、Web chat（`/api/chat/send`、`/api/chat/send/json`）——都通过**同一个**代理和**同一个**循环。统一前，各界面自带提示词和验证副本，质量分叉；最弱者会教出引擎拒绝的 schema（Snakemake 风格表 → [E017](./glossary.md#diagnostic-codes)）。

```mermaid
flowchart TB
    subgraph surfaces["Surfaces (thin adapters)"]
        cli["CLI template --ai"]
        tr["POST /api/ai/translate"]
        chat["/api/chat (SSE · JSON)"]
    end

    subgraph harness["Shared harness (oxo-flow-ai)"]
        agent["PipelineGenAgent<br/>engine-accurate prompt ·<br/>canonical TOML extraction ·<br/>injected validator"]
        loop["Orchestrator loop<br/>plan → tools → extract →<br/>validate → feedback → deliver"]
        kt["knowledge_tool_registry<br/>(read-only: bioconda · skills · pipeline<br/>graph · skill docs · screened fetch)"]
    end

    gates["Engine validation<br/>(CLI: WorkflowConfig parse ·<br/>web: workflow service)"]

    surfaces --> agent
    agent --> loop
    loop --> kt
    loop -- "validation feedback<br/>(bounded rounds)" --> gates
    loop -- "errors feed back" --> agent
```

各界面仅在适配器关注点上有差异：

| 关注点 | CLI | Web translate | Web chat |
|---|---|---|---|
| 提供方解析 | env / `ai_config.json` | 每用户 → 服务端 → env，带 Claude/OpenAI/Ollama 回退链（`OXO_FLOW_AI_FALLBACK=disabled` 限制为首个可用提供方；响应携带提供方/模型/回退归属；OpenAI 家族运行时——`openai` 或 `openai-responses`——跳过环境 OpenAI 候选） | 每用户 → 服务端 → env |
| 工具 | 完整注册表 + MCP；非只读需交互批准 | 仅只读知识注册表 | 知识注册表 + 运行诊断工具 |
| 验证器 | 核心 `WorkflowConfig` 解析 | 工作流服务 `validate_pipeline` | 同 translate |
| 纠正预算 | `--ai-max-retries`（默认 10） | 10 轮 | 10 轮 |
| 会话目的地 | `~/.oxo-flow/ai_sessions/` 归档 | 共享编排器归档失败会话；每次运行 token 用量进入操作日志 | 聊天消息进 DB；token 用量进入操作日志 |
| 失败行为 | 降级：带警告交付转录中的 TOML——提取只接受围栏段（最新优先）或可解析为 TOML 且通过结构下限的原始前缀；可解析但不完整的围栏片段为尽力回退 | 无可用提供方时 `AI_NOT_CONFIGURED`；提供方失败时模板关键词回退 | 无可用提供方时 `AI_NOT_CONFIGURED`；通过 SSE 降级交付 |

对思考型后端（输出推理块计入输出预算的模型），两个提供方级上限很重要：`OXO_FLOW_AI_MAX_TOKENS`（Claude 后端默认 16384——旧 4096 会在任何 TOML 前被推理块耗尽；16384 为思考留足空间并容纳草稿；OpenAI 兼容请求仅在显式设置变量时发送该字段，未配置部署保持端点默认值；`openai-responses` 后端遵循相同的仅显式契约，使用 Responses API 的 `max_output_tokens`）和 `OXO_FLOW_AI_TIMEOUT_SECS`（默认 300——一次运营观察记录非思考生成耗时 12–20 秒，但单轮思考超过两分钟；某 Anthropic 兼容端点后的 GLM 单轮耗时 145 秒，被旧 120 秒默认值中途杀死。这是用于证明默认值的单提供方/单主机观察，不是基准测试）。第三个开关面向代理较小模型的第三方 Anthropic 兼容代理：`OXO_FLOW_AI_CONTEXT_TOKENS` 声明端点完整上下文窗口（如对溢出返回 HTTP 400 的 GLM/DeepSeek 中继为 131072），后端随后钳制每请求 `max_tokens`——估算输入大小（UTF-16 加权字符数/4，乘 1.5 安全系数，加 4096 token 余量）在发送配置输出预算前从窗口扣除，下限为 1024，使无望超大的请求仍到达服务端，其 400 驱动转录压缩重试。Claude 始终启用钳制；OpenAI 兼容请求（含 `openai-responses`）仅在显式设置 `OXO_FLOW_AI_MAX_TOKENS` 时应用。上下文未设置时按配置发送预算（真实 Anthropic 模型在服务端确定窗口）。

编排器之下，提供方后端会重试瞬态传输失败（连接中断或重置、非 2xx 错误体截断）以及网关中断特征——空响应体的瞬态 HTTP 状态（408、502、503、504、522、524）——以短退避重试两次后再报错。2xx 响应体读取或解码失败绝不重试：提供方可能已生成并计费，因此立即作为已计费 `InvalidResponse` 呈现（对 Web 回退支出守卫为终止）。可解析错误体绝不重放（503 `model_not_found` JSON 是提供方决策，不是抖动），超时也不重试，因为重试必然再次超时，上述开关才是补救；`OXO_FLOW_AI_TIMEOUT_SECS` 下 2xx 响应体超时保持 `Timeout` 分类（504 `AI_TIMEOUT`）。所有尝试均因网关特征失败时，错误指明状态并提示端点/模型开关（`ANTHROPIC_BASE_URL` / `OXO_FLOW_AI_API_URL`、`ANTHROPIC_MODEL` / `OXO_FLOW_AI_PROVIDER`）。提供方错误确实中止生成时，编排器将转录和已记录 token 支出归档到保存会话，而非丢弃——失败前轮次是真实付费工作，CLI 降级交付路径会从该转录读取已生成 TOML。这些校准与统一本身的质量/成本证据位于 `eval/frontier/`（门禁评分基准：确定性 `validate`/`dry-run`/`lint` 判决，无 LLM 裁判）。

安全边界不因框架改变：`oxo-flow-ai` 不持有数据库或文件系统写权限；Web 界面注册无批准者的只读工具，因此非只读调用被构造性拒绝（`tests/ai_security.rs` 在源码层强制执行）。

---

## 横切设计决策 {#cross-cutting-design-decisions}

### DAG 优先执行 {#dag-first-execution}

所有工作流执行前编译为 DAG：依赖预先解析、环在浪费计算前拒绝、并行组已知、执行顺序确定。边推断**精确字符串优先**（模板输出 ↔ 输入），然后严格尽力而为（glob、声明目录、模板正则）——未解析输入保持旧版无边行为，绝不报错。

### 规划/执行分离 {#planexecute-split}

所有静态工作都在首个作业前完成：展开、门禁、排序、目标裁剪、预检。运行循环唯一意外是声明的运行时 `output_pattern` 扇出，其在完成顺序保证下前向插入实例。`dry-run` 共享相同规划代码，预览真实运行会产生的检查点状态。

### 资源是约束，不是提示 {#resources-as-constraints-not-hints}

检查 → 预留 → 执行 → 释放；不可满足的组请求快速失败，竞争时 FIFO 门控排队。同一声明驱动本地并发、集群提交和 Web runner。

### 环境隔离 {#environment-isolation}

解析 → 安装（加锁、内容哈希、缓存）→ 封装 → 执行。逐规则、逐运行、可复现；`oxo-flow env` 检查解析后状态。

### 检查点 = 执行事实 {#checkpoint-execution-truth}

状态、域、清单、耗时——先持久化，恢复时重放，精确失效。`resume` 只重跑可证明变化的任务；`status --json` 向自动化暴露同一文档。

### 进程卫生 {#process-hygiene}

每次运行在独立进程组（`pgid`）执行——取消杀死整棵树，孤儿进程不会活过运行。工作目录锁串行化写入者；环境构建全局加锁。

### 错误：库内类型化，边缘人性化 {#errors-typed-in-the-library-ergonomic-at-the-edge}

`oxo-flow-core` 返回类型化 `OxoFlowError` 变体（thiserror），调用者可匹配；CLI 附带建议呈现并非零退出。诊断引擎（CLI + Web）将原始日志映射为已知失败模式及修复。

### 异步运行时与并发 {#async-runtime-concurrency}

执行器将每作业作为 tokio task 运行；资源池位于异步互斥锁后。并发由 `-j` 和资源限制——绝不由“碰巧 spawned 了多少 task”限制。

---

## 技术栈 {#technology-stack}

| 组件 | 技术 |
|---|---|
| 语言 | Rust（2024 edition，核心禁止 `unsafe`） |
| 异步运行时 | tokio |
| CLI 框架 | clap（derive 宏） |
| Web 框架 | axum + SSE |
| 持久化 | SQLite（内嵌）· PostgreSQL（feature 门控） |
| 序列化 | serde + toml（工作流）、JSON（检查点/报告） |
| 模板 | Tera（报告） |
| 图算法 | petgraph |
| 日志/追踪 | tracing（stderr；stdout 保持机器可读） |
| 错误处理 | thiserror（库）+ anyhow（二进制） |
| 前端 | React 19 + Vite SPA |

---

## 另见 {#see-also}

- [工作流格式](./workflow-format.md)——声明式语言本身
- [通配符](./wildcards.md)——模式语法与展开语义
- [DAG 引擎](./dag-engine.md)——边推断与排序详解
- [环境系统](./environment-system.md)——后端解析与缓存
- [执行后端](./execution-backends.md)——本地与集群执行
- [云存储](./cloud-storage.md)——暂存与 S3/GCS
- [工作流版本](./versioning.md)——git ref 作为版本语义
- [Web 系统架构](./web-system-architecture.md)——Web 平台详解
- [AI CLI](./ai-cli.md)——从终端使用 AI 层
- [报告系统](./reporting-system.md)——运行报告与指标
- [诊断引擎](./diagnostics-engine.md)——错误模式库
- [术语表](./glossary.md)——共享词汇
