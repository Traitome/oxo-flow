# Web 系统架构 {#web-system-architecture}









oxo-flow-web 是 oxo-flow 的 Web 控制平面——并非 CLI 的薄包装。

---

## 设计原则 {#design-principles}

### 1. AI 原生 API 设计 {#1-ai-native-api-design}

所有端点都设计为可供 AI 智能体和浏览器使用：

- 统一结构化响应
- 长时间操作通过 SSE 流式返回
- 通过 `GET /api/openapi.json` 自发现
- 错误携带四字段 `{ code, message, detail, suggestion }` 信封；`detail` 和 `suggestion` 始终序列化，缺失时为 `null`

### 2. 意图优先的流水线编写 {#2-intent-first-pipeline-authoring}

用户描述*想要什么*（“对这个队列运行标准 RNA-seq 差异表达”），系统生成经过验证的流水线。TOML 格式成为编译目标，而非编写界面。

### 3. DAG 作为主要交互界面 {#3-dag-as-the-primary-interaction-surface}

可交互可视化图支持拖动节点、连接输入输出、检查环境/资源配置。图*就是*工作区。

### 4. 结果作为可查询数据 {#4-results-as-queryable-data}

流水线输出不仅是文件——它们是可通过 API 查询、比较和可视化的结构化数据。

### 5. 可分享、可分叉、可引用的流水线 {#5-shareable-forkable-citable-pipelines}

流水线是 URL，而非文件。分享它、分叉它。每次运行都有永久来源证明 URL。

### 6. HPC/云成为细节 {#6-hpccloud-as-a-detail}

执行后端只是下拉选项——本地、HPC 队列、Docker、云批处理。其余一切（工作区设置、文件暂存、环境解析）透明完成。

---

## 架构概览 {#architecture-overview}

Web crate 遵循**领域驱动模块化单体**模式。每个领域包含：

- `types.rs`——请求/响应结构体
- `service.rs`——纯逻辑（零 HTTP 依赖）
- `handlers.rs`——HTTP → service 适配器

```
+-----------------------------------------------+
|              Web Client (SPA)                 |
|     Interactive DAG Editor / Dashboard        |
+------------------+----------------------------+
                   | HTTP/SSE
+------------------v----------------------------+
|          oxo-flow-web (Axum Server)           |
|                                                |
|  +---------+ +---------+ +----------------+  |
|  | Auth    | |License  | | Observability  |  |
|  | OAuth2  | |Headers  | | Health/Metrics |  |
|  +---------+ +---------+ +----------------+  |
|  +---------+ +---------+ +----------------+  |
|  |Workflow | |Execution| | AI/Translate   |  |
|  |Pipeline | |Diagnose | | Explain/Interp |  |
|  +---------+ +---------+ +----------------+  |
|  +---------+ +---------+ +----------------+  |
|  |Collabor-| |  Data   | | HPC            |  |
|  |ation    | | Discovery| | Scheduler      |  |
|  +---------+ +---------+ +----------------+  |
|  +-------------------------------------------+|
|  |           Middleware Stack                 | |
|  |  (outermost first) Compression -> Trace ->| |
|  |  CORS -> RateLimit -> SecurityHeaders ->  | |
|  |  LicenseHeader                            | |
|  +-------------------------------------------+|
|  +-------------------------------------------+|
|  | StorageBackend trait (SQLite + PostgreSQL)| |
|  +-------------------------------------------+|
+------------------+----------------------------+
                   | API calls
+------------------v----------------------------+
|          oxo-flow-core (Engine)               |
|  DAG . Executor . Environment . Wildcards    |
+-----------------------------------------------+
```

### 中间件与运行时行为 {#middleware-runtime-behavior}

在 `server.rs::build_router` 中由外向内应用：

- **压缩**——tower-http `CompressionLayer`（brotli + gzip）。默认谓词跳过 `text/event-stream`，因此 SSE 端点（`/api/events`、`/api/ai/translate/stream`）不压缩流式传输。
- **追踪**——`TraceLayer` 为每请求发出 INFO `http.request` span 和完成日志（状态、延迟）；`/api/health` 使用 DEBUG，因为仪表板每 30 秒轮询（`Layout.tsx` 中 `STATUS_POLL_MS`）。
- **CORS → 限流 → 安全头 → 许可证头**——限流器位于 `Extension` 层内，以便看到共享限流状态。它先按请求路径门控：仅 `/api` 路径计数（`base_path` 挂载下为剥离前缀后的路径），因此 SPA 外壳、`/assets/...` 与静态文件完全绕过它，绝不消耗预算（issue #1887）。

静态服务与缓存：

- `/assets/*` 保存 Vite 内容哈希文件，以 `Cache-Control: public, max-age=31536000, immutable` 提供；`index.html` 保持 `no-cache`，使新部署立即生效。
- SPA `index.html`（带 `<base>`/base-path 注入）每进程计算一次并缓存内存；`GET /api/openapi.json` 背后的序列化 OpenAPI 文档同样缓存。

异步运行时卫生：

- 运行日志读取（日志、诊断、预览、收尾）和日志 tailer 使用 `tokio::fs`；`metrics.jsonl` 追加为 O(1)，仅超过 2000 行上限时截断重写。
- bcrypt 密码哈希/验证通过 `tokio::task::block_in_place` 运行，避免阻塞异步 worker。
- `GET /api/metrics` 读取共享持久 `sysinfo::System`，定向刷新 CPU/内存（真实 CPU 增量；内存字段为真正的 MB，与 `_mb` 名称一致）。

限流与 SSE：

- 限流器为滑动窗口（默认 100 请求/60 秒，可用 `OXO_FLOW_RATE_LIMIT_MAX` 和 `OXO_FLOW_RATE_LIMIT_WINDOW_SECS` 覆盖，后者上限 86400；无效值或零值警告并回退默认值），按客户端 IP 计数：默认使用传输层对端地址（可伪造的 `X-Forwarded-For`/`X-Real-IP` 头被忽略，除非 `OXO_FLOW_TRUSTED_PROXY` 标明部署在受控反向代理后，此时尊重转发头）。它仅作用于 `/api` 路径（包括未知 `/api/...` 路径返回的 JSON 404）：SPA 外壳 `/`、`/assets/...`、`/favicon.svg`、其他 SVG、SPA 深链以及其他非 API 路由（例如 `/ga4gh/wes/v1/...`）绝不计入，也绝不会收到 429。超限请求得到 `429`、标准结构化错误体（`{"code":"RATE_LIMITED", ...}`）和 `Retry-After` 头；时间戳全部过期的键机会性清除（每 1024 次检查，无后台任务）。
- `/api/events` 仅依赖 axum 15 秒 `KeepAlive` 注释 ping。订阅者落后于 100 槽广播缓冲区时，服务器发出合成 `{"type":"lagged","time":"…","data":{"missed":N}}` 事件，使客户端可重新获取，而非静默错过运行状态转换。

分享 URL 的实际行为：

- 服务器无原生 TLS，因此生成的分享 URL 默认使用实际绑定主机/端口（加 `--base-path` 前缀）的 `oxo+http://`——硬编码 `oxo+https://` 会宣传进程从未提供的 TLS。IPv6 主机字面量加方括号以保持 URL 可解析。
- `OXO_FLOW_PUBLIC_URL`（例如 `https://flows.example.com`）让反向代理部署声明公共源；生成 URL 的 scheme 和 authority 取自该覆盖。值若还带挂载路径（`https://flows.example.com/oxo-flow`，子路径部署配方），则替换本地 `--base-path` 前缀而非追加；无 scheme 的值仍生成 `oxo+http://` 但记录警告；空值警告并视为未设置；不含主机的值（包括仅端口 `:8080`）被忽略并警告，改为生成本地 URL；覆盖路径上的 IPv6 字面量加方括号。导入接受两种 scheme，因此旧 `oxo+https://` 链接继续可用。

### 操作者变量与内部/测试变量 {#operator-variables-and-internaltest-variables}

下文及部署指南记录的环境变量是面向操作者的配置项。有些变量仅供测试框架或内部进程协调（例如 `OXO_FLOW_BACKGROUND_PID_FILE`、`OXO_FLOW_TRACK_PGID`、`OXO_FLOW_STDERR_ALREADY_REDIRECTED` 和 `OXO_FLOW_TEST_*` 前缀名）。内部/测试名称属于实现细节，不是受支持的公共配置契约，可能在没有操作者发布保证的情况下变化。操作者应仅使用已文档化的变量；测试框架拥有并固定其内部名称。

服务器进程环境：

- `OXO_FLOW_BIN`——服务器为运行执行而启动的 `oxo-flow` CLI 二进制的显式路径。它是二进制搜索第一步（环境覆盖 → `CARGO_BIN_EXE_oxo-flow` → 运行可执行文件同目录 → 父目录 → `PATH`），因此陈旧 `PATH` 条目不能再静默压过有意固定值；解析路径在启动时记录（可推断来源），服务器与启动 CLI 的主/次版本不匹配时警告。
- `OXO_FLOW_WORKSPACE`——所有用户作用域服务器数据根目录（`users/<u>/inputs/`、`users/<u>/runs/<run_id>/`；旧版本的 `users/<u>/pipelines/<pipeline_id>/` 树不再写入）。默认为进程 cwd 下相对 `workspace/`；容器部署应指向持久卷。路径组件使用前进行遍历验证。

### 运行工作目录生命周期 {#run-workdir-lifecycle}

通过 `POST /api/runs` 创建的每次运行终生拥有 `users/<u>/runs/<run_id>/`。工作流快照、暂存 `include_files`、上传输入、`.oxo-flow/checkpoint.json`、日志和输出都写在那里，绝不写别处；目录名就是运行 ID，因此其他运行无法寻址它。`retry` 和 `resume-checkpoint` 是前驱谱系的显式延续，有意写入前驱树；它们不是新运行历史。已保存流水线的 `pipeline_id` 仅是关联（权限、列表、准入顺序），绝不是工作目录。这使运行记录的校验和与运行历史不可变（issue #1130 / audit RB-02）。准入是单个受保护的 `INSERT ... SELECT ... WHERE NOT EXISTS ... ON CONFLICT DO NOTHING`，已保存流水线以 `pipeline_id` 为键、临时运行以 `workdir` 为键，由 SQLite 和 PostgreSQL 上的部分唯一索引（`idx_runs_live_pipeline`、`idx_runs_live_workdir`）支撑。索引是 PostgreSQL 所需保证：READ COMMITTED 下两个并发事务都可能通过 `NOT EXISTS`，只有 `ON CONFLICT` 决定败者（影响 0 行 → 文档化的 `409 RUN_NOT_TERMINAL`）。已保存流水线槽位对流水线全局而非逐用户，因此 `workspace` 共享流水线在所有读者中只允许一个活跃运行。`retry`、`resume-checkpoint` 和 `apply-repair` 是仅有有意延续前驱工作目录的路径。

后端等价准入现已断言而非假定（`tests/admission_backend_parity.rs`）：同一共享场景驱动器通过同一 `claim_run_row` 辅助函数对两个后端运行**相同**声明，并将每个后端判定向量与一个规范契约比较（工作目录串行化声明；流水线串行化声明；并发双声明恰好接纳一个；终止前驱释放保护；零行拒绝为 `Ok(false)`——重试/恢复分支据此映射为 `409 RUN_NOT_TERMINAL` 的精确输入——绝非存储错误）。SQLite 分支无条件运行；PostgreSQL 分支由 `OXO_PG_TEST_URL` 控制，未设置时跳过。这证明单进程、单主机上这些场景的后端等价准入**判定**。[2026-11-26 实测活动](https://github.com/Traitome/oxo-flow/blob/main/docs/superpowers/audits/postgres-two-instance-2026-11-26.md)在一台主机上测量了运行维度：独立网络命名空间的两个实例共享准入和审计链，经历完整及非对称分区，连接耗尽产生有界结构化错误，正常和 `SIGKILL` 重启均恢复，逐用户配额隔离。独立物理主机、生产规模负载、逐查询超时、数据库介质损坏和跨主机时钟偏差仍未测量，因此不能声称生产等价。

运行还携带**所有者租约**：插入的 Web 进程记录 `owner_instance` 和 `heartbeat_at`。执行器保护（`RunMonitorGuard`）在请求处理器声明时创建——早于可能超过租约的生成子进程前物化和输入暂存——并移入本地启动任务、SQLite 重新附着或远程派发；心跳每 10 秒仅为已注册保护的运行续期，因此失败生成前步骤留下的排队行不会续期。30 秒 reaper 将所有者沉默 90 秒的活跃运行收尾，只读归因于包装器的 `.exit-code` 记录：仅当它晚于本次运行 `started_at`（0 则 `completed`），且仅针对 `running` 行（否则 `failed`）。只有终止写入成功（或行已终止）后才移除记录，因此瞬时写失败会在下一轮重试且结果保留。每次本地启动先清除前驱记录，远程派发在暂存前也清除，因此该窗口不会残留前驱记录；完成拉取随后带回远程运行自身记录，其 mtime 来自提交主机时钟，在跨主机时钟偏差下不是可靠新鲜度信号（文档化残余）。这是实测 `kill -9` 幽灵行的自动核对。进程绝不回收自己仍在监控的行，但会回收自己未监控的行（生成前步骤失败或终止写失败），因此单实例部署无需第二服务器即可恢复；终止行绝不选中，租约迁移前写入的行（NULL owner）跳过，使滚动升级不会误分类旧实例活跃运行。有意取舍：不向孤立 CLI 发信号；活跃所有者超过 TTL 无法连接数据库时可能被另一实例收尾（首个终止写入获胜）；租约比较假定时钟松散同步——偏差超过半个 TTL 的主机会提前回收，活动仅测一台主机；reaper 收尾属于系统核对，无审计行（链记录由行动用户进行的 API 变更）。

SQLite 服务假定每个数据库文件一个 Web 进程：启动恢复强制接纳前一进程的活跃行，因此同一文件上两个 SQLite Web 进程会争夺所有权。PostgreSQL 才是多实例后端。

这些目录树不会自动回收：长寿命服务器会永久为每次运行累积一个 `users/<u>/runs/<run_id>/`。手动清理器为 [`oxo-flow runs gc`](../commands/runs.md)，仅删除超过年龄门限的终止运行树，绝不删除活跃运行、后续重试/恢复仍指向的树，或带声明受保护输出的树；运行行间共享 `workdir` 字符串正是它使用的谱系信号。

---

## UI 测试覆盖 {#ui-test-coverage}

SPA 已发布界面由 `frontend/e2e/` 中 Playwright 规格针对真实 Web 服务器测试。个别规格 stub 所需特定端点以强制状态——AI 提供方/聊天、流水线验证、认证和文件下载——而核心流程、移动端、WCAG 和 Metro 规格驱动真实服务器。`make frontend-test` 本地运行套件；CI `e2e` 作业在断言所服务 bundle 为新构建产物后，运行相同 `npx playwright test`，不设置 AI 提供方环境（因此门禁覆盖 AI 禁用 Dashboard/Settings 状态）。

| 界面 | 规格 | 断言契约 |
|---|---|---|
| 浏览器 E2E：编写 → 验证 → 运行 → 监控 | `core-flows.spec.ts` | 编辑器渲染 TOML + DAG，验证徽章反映真实 `POST /api/pipelines/validate`，Save 创建流水线，Stage 4/5 用例创建真实运行，再验证来源/校验和及监控/报告中的输出预览。 |
| 移动视口 | `mobile-viewport.spec.ts` | 390×844 下路由内容不溢出：dashboard、pipelines、editor、runs、monitor 和 settings 路由上 `.main-content.scrollWidth <= clientWidth + 1`（仅文档级检查无效，因为 `body`/`.main-content` 裁剪 `overflow-x`）。负控制注入 2000px 子元素并证明检测器报告。导航抽屉可到编辑器，启用的 Run 按钮打开运行对话框且关闭控件在视口内；React Flow 画布不加宽路由内容。 |
| WCAG / 可访问性 | `accessibility.spec.ts` | axe-core 以 WCAG 2.0/2.1 A + AA 标签集扫描两种配色下的主路由——`/`、`/pipelines`、`/editor`、`/runs`、`/monitor`、`/settings`、`/login`、已配置和未配置两种状态的 `/chat`、`/clusters`、`/audit`、`/docs`、`/users` 以及用 mock 落地数据渲染的 `/share/:token`——加上 AI 已配置的 `/settings` 状态（已填写的密钥/模型/URL、Configured 状态徽章、管理员 webhook 区）、两种配色下的画布编辑器模式（`/editor` 加 `oxo_editor_mode=canvas`：React Flow 规则卡片和 CodeMirror TOML 面板），以及三次移动视口扫描（两种配色抽屉关闭和打开）。任何违规使规格失败。没有禁用 axe 规则——门禁发现的问题已在 UI 修复（包括画布规则卡 `label-content-name-mismatch`、深色 TOML 语法对比度、带标签的 Settings AI/webhook 字段、`/docs` 领域筛选下拉框名称，以及深色聊天上下文标签对比度）。AI 配置端点对已配置/未配置变体做了 mock，因此无论主机是否设置提供方环境，两种 AI 状态都受门禁覆盖。扫描路由见规格头。 |
| Metro 帧时间预算 | `metro-performance.spec.ts` | 6 规则工作流在 Rule → Process → Module 间切换（每次 Sugiyama 重排），点击后用 `performance.now` 加两次 `requestAnimationFrame` 测量交互到下一绘制延迟。站点数证明切换重组（Rule = 6，Process = 1）；最差样本 < 750 ms，中位数 < 300 ms。 |
| 键盘图导航 | `metro-canvas.spec.ts` | Metro 站点键盘访问由 issue #1148 / ledger UX-06 负责；该规格随键盘访问变更发布，此处不重复。 |
| Desktop（wry/tao）生命周期 | `scripts/desktop-smoke.sh`（CI `desktop` 作业，`make desktop-smoke`） | 针对隔离 `HOME` 构建并启动，内嵌服务器创建锁和 SQLite 数据库，第二个实例按文档消息拒绝，SIGTERM 退出 0。见 `docs/guide/src/how-to/desktop-app.md` → Verification。 |

套件有意不覆盖：像素渲染、真机移动手势、axe-core 规则集评估之外的屏幕阅读器输出，以及 Windows 桌面生命周期（发布流水线不构建 Windows bundle，smoke 测试仅 POSIX）。屏幕阅读器缺口并非偶然：axe-core 检查屏幕阅读器*消费*的可访问性树，但不运行屏幕阅读器，因此 Metro 键盘路径和移动抽屉的朗读输出仍是**手动且未测量**——未进行 NVDA/JAWS/VoiceOver/TalkBack 验证。Windows 桌面源码兼容但未构建、CI 未测试；见 `docs/guide/src/how-to/desktop-app.md` → Windows。

## 领域驱动模块结构 {#domain-driven-module-structure}

| 领域 | 路径 | 职责 |
|---|---|---|
| **workflow** | `domains/workflow/` | 流水线解析、验证、准备、DAG、格式化、lint、统计、diff、导出、搜索、数据发现、插件验证 |
| **execution** | `domains/execution/` | 运行创建/状态/取消/重试、诊断引擎（31 种错误模式）、沙箱工作区；运行委派给 `oxo-flow` CLI 子进程，由它负责检查点和失效 |
| **ai** | `domains/ai/` | AI 翻译、解释、解读、优化；生成在提供方备用链上运行共享智能体 + 编排器框架（见 [架构 → AI 子系统](architecture.md)） |
| **auth** | `domains/auth/` | 登录、会话管理、ORCID/GitHub OAuth2、RBAC |
| **chat** | `domains/chat/` | 实时 AI copilot 聊天和流式输出；生成使用与 translate 相同框架，另有只读运行诊断工具 |
| **clusters** | `domains/clusters/` | 通过 SSH 远程提交集群、作业轮询、结果拉回 |
| **collaboration** | `domains/collaboration/` | 分叉、分享、导入流水线（流水线 diff 位于 `domains/workflow/`） |
| **dag** | `domains/dag/` | DAG 专用类型和操作 |
| **observability** | `domains/observability/` | 健康检查、系统信息、运行时指标、结构化日志（3 层）、审计、SSE |
| **infra/db** | `infra/db/` | StorageBackend trait 及 SQLite/PostgreSQL 实现；迁移后的元数据界面和启动时 PostgreSQL 能力矩阵 |
| **infra/license** | `infra/license.rs` | 许可证提示文本、横幅、X-OxoFlow-License 头中间件（Web UI 页脚标签位于 SPA `frontend/src/components/Layout.tsx`） |
| **infra/sse** | `src/sse.rs` | 执行事件实时 SSE 广播通道 |
| **hpc** | 核心 `cluster.rs::generate_submit_script`（`crates/oxo-flow-core/src/cluster.rs`） | Slurm 提交脚本生成；调度器检测保留在 Web crate |

### 持久运行时状态 {#durable-runtime-state}

配额状态——逐用户计数、逐运行资源预留和限制行——位于存储后端（`quota_usage`、`quota_reservations`、`quota_config`），不在进程内存。准入为一次原子 compare-and-swap 加预留插入，因此并发请求在数据库上串行化，重启保留用量，共享数据库的多服务器实例执行相同计数和限制。每次运行按其将要执行的计划的**峰值并发需求**计费——由有效配置（已应用 `[defaults]`、已展开 fan-out）得出，是该运行实际启动的 `-j` 并发宽度下的并发需求上界，并按本机检测到的 cgroup 感知上限封顶（issue #1720）——而不是全部声明规则之和，而它强制执行的声明内存上限是该峰值未封顶的值；见 [Quota](web-api.md#quota)。Linux 本地执行运行还通过启动 CLI 进程树的 `RLIMIT_DATA` 强制工作流声明内存；其他平台和远程（集群）运行仍仅供参考——见 [Quota → 声明资源强制](web-api.md#declared-resource-enforcement)。

### 哈希链审计轨迹 {#hash-chained-audit-trail}

审计轨迹分两层，可变性不同：

- `audit_logs`——可变列表界面（`GET /api/audit`、Audit 页面）。行在变更前写入、变更后收尾，用户账户删除时级联删除。
- `audit_chain` + `audit_chain_head`——仅追加 SHA-256 链。每次审计写入（pending 意图、终止收尾、旧式 handler 后行）在同一事务中追加一个不可变事件，携带完整规范记录。每个事件对固定字段集哈希并命名前驱哈希；唯一 head 行指明链尾（genesis = seq 0，64 个零十六进制位）。没有代码路径更新或删除链行；数据库级篡改由验证检测而非阻止（见下文限制）。

追加串行化采用后端原生机制：SQLite 打开 `BEGIN IMMEDIATE`（读取 head 前取得写锁），PostgreSQL 在每次链写入首语句对 head 行 `SELECT … FOR UPDATE`。`begin`/`finalize`/`record` 顺序相同，因此追加不会死锁，也不会产生 seq 缺口或重复。这是**构造上**成立——写锁/行锁就是串行化点。实测 PostgreSQL 证据仅一台主机：两个实例（含独立网络命名空间）产生字节相同的 40/70 事件导出；非对称分区和未提交事务中 `SIGKILL` 崩溃均留下可验证链（[活动报告](https://github.com/Traitome/oxo-flow/blob/main/docs/superpowers/audits/postgres-two-instance-2026-11-26.md)）。独立物理主机、远程数据库、生产规模、介质损坏和跨主机时钟偏差仍未测量。（SQLite 在一台主机上串行化共享文件进程；网络文件系统上的 SQLite 文件不是受支持部署。）finalize 幂等：`(audit_id, phase)` 唯一索引只允许一个终止事件，重复 finalize 为 no-op，首个终止结果胜过后来冲突结果（文档化行为，不是错误）。快照（`audit_chain_snapshot`）在一个事务中读取 head、事件和 `audit_logs`——SQLite WAL 读快照稳定；PostgreSQL 对 head `FOR SHARE` 使链追加者等待——因此导出相对链追加一致。它不是完全串行化读：PostgreSQL READ COMMITTED 下每个普通 `SELECT` 取新快照，并发用户删除（`users` → `audit_logs` 级联，唯一不取 head 锁而修改日志行的写入者）可能在事件读取和日志读取间提交，使未篡改链出现瞬时 `MISSING_LOG_ROW`。

导出为规范格式（`oxo-flow.audit-chain/v1`：键排序、规范元数据 JSON、新行固定 `YYYY-MM-DDTHH:MM:SS.ffffffZ` 时间戳），可用 `oxo-flow audit verify` 离线验证（0 有效、2 无效/篡改、4 格式错误并带 `AUDIT_EXPORT_INVALID`）。Web `GET /api/audit/chain/verify` 对删除、重排、插入、修改、重复 phase、错误 genesis 和截断返回 200 及 `ok:false` 发现。

直言之限制：链不是签名，也不是外部公证。能一致重写整条链和 head 的行为者——包括删除所有事件并将 head 重置为 genesis——会通过本地验证；只有此前导出的文档能暴露后来整体重写。审计行级联删除按设计显示为 `MISSING_LOG_ROW`。链不覆盖升级前 `audit_logs` 行（迁移不回填），也不证明服务器自己写入的事件真实。结构损坏链——`audit_chain_head` 行缺失或删除——有意不返回 200 发现：快照无法表示，两个端点均返回 `500 DB_ERROR`（失败关闭；此状态下每次审计写入也失败），无 head 的导出对离线验证器是格式错误输入（退出 4）。

### 租户执行边界 {#tenant-execution-boundary}

每次本地执行运行都经过单一入口（`spawn_background_run_with_args`），在 CLI 进程树（及其派生的每个规则 shell）上叠加五层独立 OS 控制：

1. **环境允许列表（始终启用，全平台）**——子进程由引擎规则 shell 策略重建；服务器 secret 绝不随行。
2. **资源上限（Linux，可选）**——声明内存对应 `RLIMIT_DATA`，加操作者全局 `RLIMIT_CPU`/`RLIMIT_NPROC`。上限安装在包装器上，并由以下每层隔离继承。
3. **内核文件系统/网络沙箱（Linux 5.13+，可选）**——`OXO_FLOW_WEB_SANDBOX=landlock` 在 `pre_exec` 钩子安装 Landlock 规则：派生树可读+执行系统目录和引擎二进制，只能写运行工作目录、逐运行临时目录和操作者引擎目录；`/proc`、`/sys`、`/etc`、服务器 `$HOME`、工作区根和其他租户工作目录在内核层拒绝；内核 6.7+（ABI v4）拒绝 TCP bind/connect，6.10+/6.12+（ABI v5/v6）限制抽象 UNIX socket 和信号。失败关闭：无法满足的沙箱请求拒绝启动。
4. **用户 + PID 命名空间（Linux，可选，本地运行）**——`OXO_FLOW_WEB_ISOLATION=userns` 通过 `unshare --user --map-root-user --pid --fork --mount-proc --kill-child=SIGTERM` 启动 CLI：运行在自身用户命名空间内为 root（外部为服务器 uid，因此工作目录所有权不变），是私有 PID 命名空间中 PID 1，带私有 `/proc`，既不能看到也不能向主机或兄弟租户进程发信号（主机侧信号仍可到达——取消由此实现）。使用前探测可用性（AppArmor/sysctl 主机前提），请求但不可用则启动失败——绝不静默降级。与 Landlock 模式互斥：在 Landlock ABI 4 主机实测，`unshare` 映射写入目标是派生子进程的动态 `/proc/<pid>`，执行前静态规则无法授予而不重新暴露主机 `/proc`。
5. **进程组记账（始终启用）**——运行拥有进程组，因此取消/暂停/恢复信号整个树；有命名空间时，组 SIGTERM 直达 `sh`、`unshare` 和命名空间 init（捕获信号的 CLI 会优雅关闭），`unshare` 父进程自身终止时 `--kill-child=SIGTERM` 兜底，init 忽略 SIGTERM 时 5 秒 SIGKILL 升级拆除命名空间。

   第 4 层的替代方案（与之互斥）是 OPT-20 **原型** `OXO_FLOW_WEB_ISOLATION=cgroupv2-uid`（`cgroup_uid.rs`）：服务器——必须 root——从 `OXO_FLOW_RUN_UID_POOL` 租用数字 uid，在 `OXO_FLOW_CGROUP_ROOT` 下创建逐运行 cgroup v2，设置 `memory.max`/`memory.swap.max`/`pids.max`/`cpu.max`，将工作目录 chown 给运行 uid（`0700`），通过 `setpriv` 启动；root `pre_exec` 钩子在首次 exec 前将子进程写入 `cgroup.procs`（子进程不能自行迁移——内核检查源 cgroup 文件权限以阻止迁出；从 systemd session scope 实测 EACCES）。不同真实 uid 给每租户独立 DAC 身份（其他租户工作目录不可读、进程不可发信号）和独立逐 uid `RLIMIT_NPROC` 预算；cgroup 在自身内计费并 OOM 终止租户内存峰值（`OXO_FLOW_CGROUP_SWAP_MAX=0` 时硬 OOM 语义——仅 swap 会软化 `memory.max`）。租约保护在所有退出路径排空 cgroup、删除、恢复工作目录并归还 uid。残余风险在 Web API 参考中明确列出：UDP/ICMP 和网络、特权服务器本身（仅租户↔租户）、进程内 uid 池、服务器崩溃导致 cgroup 泄漏、环境存储/模块缓存写入，以及仅本地范围。双租户对抗证据为 `rb01_cgroup_uid_adversarial.rs`；此模式为原型，待安全审查。

实现位于 `crates/oxo-flow-web/src/executor.rs`（启动入口和 rlimit `pre_exec` 钩子）、`crates/oxo-flow-web/src/sandbox.rs`（Landlock）、`crates/oxo-flow-web/src/userns.rs`（命名空间）和 `crates/oxo-flow-web/src/cgroup_uid.rs`（cgroup v2 + 逐运行 uid）；已执行与残余风险矩阵、参数参考和双租户对抗证据（`rb01_sandbox_adversarial.rs`、`rb01_userns_adversarial.rs`、`rb01_cgroup_uid_adversarial.rs`）见 [Create Run → 租户隔离](web-api.md#tenant-isolation-and-the-run-sandbox)。逐租户容器仍是部署模式，不是强制功能——远程（集群）运行在集群主机上受集群自身控制执行，两种隔离模式均不适用。

---

## API 命名空间 {#api-namespace}

```
/api
├── /health                 # Health check (with license, mode, component status)
├── /system                 # System info
├── /metrics                # Runtime metrics (CPU, memory, active runs)
├── /openapi.json           # OpenAPI 3.1 spec
├── /events                 # SSE event stream (real-time execution updates)
├── /audit                  # Audit logs (structured, with result field)
├── /hpc                    # HPC scheduler status (SLURM, PBS, etc.) — hpc mode only
│
├── /auth
│   ├── /login              # Login (username/password)
│   ├── /me                 # Current session info
│   └── /oauth/...          # OAuth2 authorize / callback
│
├── /license
│   ├── /                   # License status (type, validity, contact)
│   └── /upload             # Upload commercial license file
│
├── /users                  # User list/create/delete (admin)
│
├── /pipelines (new v0.8 API — replaces /workflows)
│   ├── /parse              # Parse TOML → structured pipeline
│   ├── /validate           # Validate pipeline DAG
│   ├── /prepare            # Prepare (expand wildcards, resolve envs)
│   ├── /dag                # Build DAG as JSON
│   ├── /format             # Canonical TOML formatting
│   ├── /lint               # Lint pipeline (valid + errors/lint findings)
│   ├── /stats              # Aggregate pipeline statistics
│   ├── /diff               # Diff two pipelines (by TOML content)
│   ├── /export             # Export Docker/Singularity packaging
│   ├── /search             # Search pipelines by name, tags, content
│   ├── /                   # GET: list pipelines; POST: save pipeline
│   ├── /{id}               # GET/PUT/DELETE pipeline by ID
│   ├── /{id}/fork          # Fork into user workspace (v0.8 collab)
│   └── /{id}/share         # Share pipeline (v0.8 collab)
│
├── /pipelines/import       # Import from oxo+http(s):// share URL (v0.8 collab)
│
├── /runs
│   ├── /                   # POST: create run; GET: list runs
│   ├── /{id}               # Run detail with log tail
│   ├── /{id}/status        # Real-time status (nodes, timeline, resources)
│   ├── /{id}/dag-status    # DAG JSON + per-node live status
│   ├── /{id}/diagnostics   # Diagnostic engine results (31 error patterns)
│   ├── /{id}/logs          # Execution logs
│   ├── /{id}/results       # Output files with sizes
│   ├── /{id}/retry         # Smart retry (failed + downstream only)
│   ├── /{id}/cancel        # Cancel running workflow
│   ├── /{id}/pause         # Pause running workflow
│   └── /{id}/resume        # Resume paused workflow
│
├── /data
│   ├── /analyze            # Scan files → detect format, suggest pipeline
│   ├── /reference          # Reference genome discovery
│   ├── /perceive           # Data perception (AI Companion)
│   ├── /reference/status   # Reference genome status
│   └── /samplesheet/parse  # Parse a samplesheet
│
├── /templates
│   ├── /                   # GET: list templates; POST: create
│   └── /{id}               # GET/DELETE template
│
├── /plugins
│   └── /validate           # Validate plugin manifest + signature
│
├── /ai
│   ├── /translate          # Natural language → validated .oxoflow (JSON)
│   ├── /translate/stream   # Same, streamed over SSE
│   ├── /explain            # Explain run failure + suggest fix
│   ├── /interpret          # Interpret results with caveats
│   ├── /optimize           # Optimize pipeline parameters
│   └── /config, /test      # AI provider configuration
│
├── /chat                   # AI Companion: /send, /send/json, /sessions
│
└── /pipeline/{id}          # DAG edit API: /command, /undo, /redo
```
（完整 API 参考见 [Web API](./web-api.md)——OpenAPI 3.1 规范由 utoipa **代码生成**，在任何运行服务器上由 `GET /api/openapi.json` 实时提供。）

---

## 结构化错误响应 {#structured-error-response}

所有错误遵循此格式——`detail` 和 `suggestion` **始终**存在，handler 未提供额外上下文时序列化为 `null`（客户端可无条件解析四字段形态）。填充的上下文携带可操作文本（例如 `429` 响应体带 `detail: "retry in <N>s"`）：

```json
{
  "code": "AUTH_REQUIRED",
  "message": "Authentication required in team/hpc mode",
  "detail": null,
  "suggestion": "Login at POST /api/auth/login to obtain a session token"
}
```

### 错误代码 {#error-codes}

| 代码 | HTTP 状态 | 说明 |
|---|---|---|
| `MISSING_FIELD` | 400 | 缺少必需请求字段（如 `toml_content`） |
| `DAG_EDIT_ERROR` | 400 | DAG 编辑命令被拒绝（未知操作、缺少字段） |
| `AUTH_REQUIRED` | 401 | 需要认证 |
| `AUTH_FAILED` | 401 | 登录凭据无效 |
| `TOKEN_EXPIRED` | 401 | 仅竞争情形：会话通过存储查找（`expires_at > now`），但在 handler 比较前跨过过期。已过期、未知或撤销 token 返回 `INVALID_TOKEN`（存储查找过滤）；无 token 返回 `AUTH_REQUIRED` |
| `ACCESS_DENIED` | 403 | 权限不足 |
| `NOT_FOUND` | 404 | 资源未找到 |
| `NO_UNDO` / `NO_REDO` | 404 | DAG 编辑历史存在，但请求方向已耗尽 |
| `EDIT_HISTORY_UNAVAILABLE` | 409 | 此身份 + 流水线无 DAG 编辑历史（从未编辑，或服务器重启/LRU 淘汰丢失）；undo/redo 失败关闭 |
| `EDIT_HISTORY_STALE` | 409 | 提供的 `toml_content` 不是记录 DAG 编辑历史末端；不应用任何内容 |
| `OAUTH_INVALID_STATE` | 400 | OAuth CSRF state 缺失、未知、格式错误、重放或超过 10 分钟 TTL |
| `OAUTH_STATE_MISMATCH` | 400 | OAuth CSRF state 为不同提供商、redirect URI 或浏览器签发（绑定 cookie 缺失/不匹配）。浏览器绑定不匹配不会披露具体失败的组件；提供商/重定向不匹配按设计注明期望值 |
| `OAUTH_REDIRECT_NOT_ALLOWED` | 400 | OAuth 重定向目标源不在服务器允许列表 |
| `RATE_LIMITED` | 429 | 超过 API 请求速率（带 `Retry-After`） |
| `AUDIT_WRITE_FAILED` | 500 | 安全相关操作的**必需**审计行无法持久化；请求失败关闭。审计行在变更前写入（handler 前持久 `pending` 意图，之后收尾），使崩溃不会留下已提交变更却无审计行 |
| `DB_ERROR` | 500 | 存储操作失败（查询/插入/更新/删除）；通用消息绝不回显驱动错误 |
| `DB_ERROR` | 503 | 未初始化存储后端（`"Database not available"`）；运行端点在路由器门禁返回 `RUNS_REQUIRE_STORAGE_BACKEND` |

领域代码（均为 400）包括 `PARSE_ERROR`、`VALIDATE_ERROR`、`PREPARE_ERROR`、`DAG_ERROR`、`LINT_ERROR`、`STATS_ERROR`、`DIFF_ERROR`、`EXPORT_ERROR`、`RUN_ERROR`、`RETRY_ERROR`、`DATA_ERROR`、`REF_ERROR`、`PLUGIN_ERROR`、`AI_TRANSLATE_ERROR`、`AI_EXPLAIN_ERROR`、`AI_INTERPRET_ERROR`、`AI_OPTIMIZE_ERROR`、`CHAT_ERROR`、`INVALID_URL`。

---

## 列表响应 {#list-responses}

列表端点没有统一信封：

- `GET /api/runs` 使用游标分页——`{items, next_cursor, total}`，`next_cursor: null` 表示最后一页。
- `GET /api/audit` 使用偏移分页——`{entries, days, page, per_page, total}`，`per_page` 上限 200。
- 多数其他列表端点返回裸 JSON 数组，最多 100 项（`GET /api/pipelines` 最多 100，按最后更新排序）。文档化例外为 `GET /api/chat/sessions`（20）、`GET /api/files`（1000）和流水线修订列表（50）。
- `GET /api/templates`、`GET /api/users`、`GET /api/clusters` 和 `GET /api/auth/keys` 返回所有行，有意为不设上限的管理/自助列表。

```json
[{ "id": "...", "name": "...", ... }]
```

---

## AI 智能体集成指南 {#ai-agent-integration-guide}

### 发现 {#discovery}

```
# Start here to discover the full API surface
GET /api/openapi.json
```

### 端到端工作流 {#end-to-end-workflow}

```
1. GET /api/health              # Check server availability
2. POST /api/auth/login         # Authenticate (team/hpc mode)
3. POST /api/ai/translate       # [AI] "Run standard RNA-seq differential expression"
4. POST /api/runs               # Execute the pipeline (POST the TOML content)
5. GET  /api/events             # SSE real-time progress (optional)
6. GET  /api/runs/{id}/results  # Get structured results
```

### API 流式传输 {#api-streaming}

AI 流水线生成通过专用流式端点支持 SSE：

```
POST /api/ai/translate/stream
Accept: text/event-stream

event: progress
data: {"step": "intent", "message": "Intent received", "intent": "..."}

event: progress
data: {"step": "match", "message": "Matching templates...", "templates_count": 5}

event: progress
data: {"step": "generate", "message": "Generating pipeline via AI..."}

event: done
data: {"pipeline_id": "...", ...}
```

---

## SPA 交互模式 {#spa-interaction-patterns}

前端（`frontend/`，React 19 + TypeScript）遵循共享 UX 约定，使各页面行为一致：

- **可折叠部分**：设置部分、Rule Inspector 字段组（输入/输出、资源、高级）和运行监控告警卡 + Recent Events 表折叠在可点击标题后（`role="button"`、`aria-expanded`、Enter/Space 切换、旋转 chevron）。设置和 Rule Inspector 默认展开，监控告警卡默认展开（每告警一张）；Recent Events 对每次运行默认折叠，避免告警爆发淹没实时视图。折叠只隐藏子元素；表单状态在父组件，因此不丢失草稿。
- **统一样式确认对话框**：破坏性操作（删除流水线）打开共享 `Modal` 而非 `window.confirm`——原生对话框无法设置样式，且阻塞内嵌桌面 shell 事件循环。Modal 支持 Escape/背景关闭、焦点陷阱和焦点恢复。
- **如实呈现 AI 禁用状态**：Dashboard 入口卡和聊天输入框按调用方有效 AI 状态门控（来自 `GET /api/ai/config/user` 的 `effective_configured`，带共享 `is_configured` 回退和失败关闭的 `false`），而非仅看共享运行时快照，因此 team 非管理员自己保存的密钥在共享运行时未配置时也能启用聊天，失败关闭的逐用户行在共享运行时已配置时仍禁用聊天。当前调用方解析不到可用提供商时，Dashboard 入口卡显示链接 `/settings` 的“configure AI”行动号召（注明服务端配置），聊天编辑器交接 CTA 只在编辑器上下文外渲染。
- **统一应用导航**：SPA 只有一个主导航——在 `Layout.tsx` 定义一次的分区侧栏（`WORKSPACE` / `INTELLIGENCE` / `INFRASTRUCTURE` / `ADMINISTRATION`），逐项角色门禁；头部有意不放导航。≥1280px 侧栏可折叠（240px ↔ 72px 图标栏，每设备 localStorage 持久化，Ctrl/Cmd+B 切换）；1024–1279px 强制图标栏；低于 1024px 变为头部按钮打开的抽屉——`role="dialog"`，带焦点陷阱、打开时移入焦点、Escape/遮罩/路由变化关闭。图标栏 tooltip 在悬停和键盘聚焦时显示。版本和许可证在每个应用内路由页脚显示；Dashboard 另从 `health.version` 渲染 Version 统计卡（运行引擎版本一眼可见）。`/login` 是应用 shell 外的独立居中卡片（与 `/share` 同模式），不显示应用页脚。
- **轮询稳定 UI 状态**：运行监控展开/折叠选择以稳定告警标识（`alert_id`，回退 `rule-prediction`）为键，因此跨 5 秒轮询重渲染保留。
- **监控画布真实环境标签**：运行监控 DAG 画布按运行实际包装环境绘制每规则——`GET /api/runs/{id}/dag-status` 以运行路径相同方式从运行自身流水线快照解析（与 `run`/`dry-run` 相同 `apply_defaults` 合并：`env_group` → 规则内联环境 → `[defaults] environment`），画布渲染该类型（`conda`、`mamba`、`pixi`、`docker`、`singularity`、`venv`、`modules`、`system`），而非全部画成 `system`。编辑工作流后不再映射快照规则的节点（孤立实例）标为 `unknown`——画布绝不猜测 `system`。标签逐规则，因此同规则实例共享；Metro 视图流程分组按真实环境拆分站点。
- **端到端工作流生命周期与命令面板**：Command Center（`Dashboard.tsx`）展示 5 阶段生命周期架构网格（`1. Data & Samples` → `2. Author & AI` → `3. Validate & Lint` → `4. Execute & Guard` → `5. Provenance & Report`），直链对应编辑器模态框（`/editor?modal=data`、`/editor?modal=engine`）和监控标签。`Layout.tsx` 中全局键盘 Command Palette（`⌘K` / `Ctrl+K`）可快速搜索页面、生命周期模态框和主题/语言切换，不增加头部导航链接。编辑器集成样本表队列解析（`POST /api/data/samplesheet/parse`）、工作区文件上传（`GET/POST /api/files`）、厂商 MD5 交付验证（`POST /api/data/verify`）、`[engine]` 磁盘压力和受保护树配置、规范格式化（`POST /api/pipelines/format`）及最佳实践 lint（`POST /api/pipelines/lint`）；运行启动器和监控暴露 `--provenance`（`GET /api/runs/{id}/provenance-verify`）、`--allow-protected-drift`（`GET /api/runs/{id}/protected-drift`）、`--arg KEY=VALUE` 覆盖和输出文件预览/下载（`GET /api/runs/{id}/files`）。

## 前端技术栈与路由 {#frontend-stack-and-routes}

SPA 是 Vite 构建的 React 19 + TypeScript 应用（`frontend/`）。客户端路由使用 React Router；交互 DAG 画布使用 React Flow（`@xyflow/react`）和 d3-dag 布局；API 客户端基于 fetch 并呈现结构化错误信封；实时运行更新通过 SSE（`EventSource`）。样式使用 CSS 自定义属性和响应式布局：除非显式固定浅色/深色（持久化为 `oxo_theme`），否则主题跟随 OS `prefers-color-scheme`。

| 路由 | 页面 | 说明 |
|---|---|---|
| `/` | Dashboard | 引擎状态、最近运行、快捷操作 |
| `/editor` | Pipeline Editor | TOML 编辑器 + 交互 DAG 查看器 + AI 生成 |
| `/pipelines` | Pipeline Library | 浏览和使用流水线模板 |
| `/runs`, `/runs/:id` | Run Monitor | 运行历史、SSE 实时事件、运行详情 |
| `/login` | Login | team/HPC 模式登录 |
| `/chat` | Chat | 实时 AI copilot 聊天 |
| `/clusters` | Clusters | 集群调度器提交和监控 |
| `/users` | Users | 用户管理（管理员） |
| `/audit` | Audit | 审计日志浏览器 |
| `/settings` | Settings | 服务器设置和 AI 配置 |
| `/docs` | API Docs | 内嵌 OpenAPI/Swagger 查看器 |
| `/share/:token` | Share | 通过 token 查看共享流水线 |

关键前端模块：

- `frontend/src/components/Layout.tsx`——侧栏导航 + 主内容 outlet
- `frontend/src/components/WorkflowCanvas.tsx`——React Flow + d3-dag 交互 DAG
- `frontend/src/api/client.ts`——带结构化错误处理的类型化 API 客户端
- `frontend/src/api/types.ts`——匹配 Rust API 响应的 TypeScript 类型
- `frontend/src/utils/identityStorage.ts`——身份作用域客户端状态（issue #1144 / UX-02）；见[浏览器存储与账户切换](../how-to/web-editor.md#browser-storage-and-account-switching)。不要在此模块外新增账户作用域 `localStorage` 键

!!! info "中文翻译说明"
    本页由 coding agent 直接依据英文原文逐页翻译；命令、代码、路径和诊断标识符保持不变。如语义存在疑问，请以英文原文为准；欢迎提交术语或译文修正。

    [阅读英文原文](https://oxo-flow-docs.invalid/latest/reference/web-system-architecture/)
