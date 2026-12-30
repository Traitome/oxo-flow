# Web API {#web-api}

!!! info "中文翻译说明"
    本页由 coding agent 直接依据英文原文逐页翻译；命令、代码、路径和诊断标识符保持不变。如语义存在疑问，请以英文原文为准；欢迎提交术语或译文修正。

    [阅读英文原文](https://oxo-flow-docs.invalid/latest/reference/web-api/)

oxo-flow 内置 REST API 服务，用于构建、验证、运行和监控生物信息学工作流。服务基于 [axum](https://github.com/tokio-rs/axum)，采用**领域驱动的模块化单体**架构。


---

## API 设计约定 {#api-design-conventions}

- **响应封装**：成功响应直接返回 JSON 对象或数组；错误统一为 `{ code, message, detail, suggestion }`——`detail` 和 `suggestion` 始终存在，没有额外上下文时为 `null`
- **错误**：`code` 是每种失败类别稳定的语义字符串（`AUTH_REQUIRED`、`NOT_FOUND`、`RUN_RATE_LIMITED`、`AI_TIMEOUT` 等）。引擎[诊断码](./glossary.md#diagnostic-codes)（`E0xx`）出现在 `message` 中（例如解析失败以 `RUN_ERROR` 上报，消息内含 `E017: unknown key …`），而不是作为封装中的 `code`
- **列表**：`GET /api/runs` 返回游标分页封装 `{ items, next_cursor, total }`（limit ≤ 500，支持 `status`/`q` 过滤）。`GET /api/audit` 返回偏移分页封装 `{ entries, days, page, per_page, total }`（`per_page` ≤ 200）。其他列表端点均返回裸数组；大多数最多 100 项，已说明的例外为 `GET /api/chat/sessions`（20）、`GET /api/files`（1000）和流水线修订列表（50）。`GET /api/templates`（全部模板）、`GET /api/users`（全部账户）、`GET /api/clusters`（全部连接）和 `GET /api/auth/keys`（当前用户的机器凭证）按设计**不设上限**——它们都是小规模管理或自助列表。
- **版本化**：所有端点使用 `/api/` 前缀
- **身份验证**：在 team/hpc 模式下，受保护端点接受 `Authorization: Bearer <token>` 会话令牌或 `X-API-Key` 请求头。`GET /api/openapi.json` 生成的 OpenAPI 规范同时声明 `bearerAuth` 和 `apiKey` 安全方案，并标记每个操作的安全要求：受保护操作列出两种方案，公开操作声明 `security: []`。公开/受保护的划分与认证中间件使用同一谓词（`server::is_public_route`），因此规范和运行时门禁不会漂移。公开端点（健康检查、登录、许可证、openapi.json 等）无需认证。
- **自描述**：`GET /api/openapi.json` 提供 OpenAPI 3.1 规范。该规范由每个路由处理器上的 `#[utoipa::path]` 注解通过 [utoipa](https://github.com/juhaku/utoipa) **自动生成**，不存在手工维护的静态文件。每个解析请求体的处理器都声明 `requestBody` schema，每个 JSON 请求体都引用具名 `ToSchema` 组件并记录属性（空 `{}` schema 会失败；目前 documented free-form 例外列表为空）。面向读者的操作文案集中在 `crates/oxo-flow-web/src/openapi_docs.rs`，由 `DocumentationAddon` 修饰器应用：每个操作都有简短的描述性摘要和至少一句话的说明（没有 `METHOD /path` 占位符，也不含内部 issue 编号引用），规范还声明顶层 `tags` 元数据（每个标签一行说明）以及相对 `servers` 条目：实际挂载点——默认根路径为 `/`，配置了 `--base-path` 前缀（如 `/oxo-flow`）时则为该前缀。`crates/oxo-flow-web/tests/openapi_gate.rs` 是漂移门禁：它断言路由器中的每条路由都出现在规范中、每个 `ApiJson<T>` 处理器都记录请求体、每个 JSON 请求体都有非空 schema、每个操作都声明安全姿态，并且每个操作都有经整理的摘要与说明及已声明标签元数据，因此缺少这些注解的新路由会使 CI 失败。

### 结构化错误格式 {#structured-error-format}

所有错误均返回统一 JSON 格式：

```json
{
  "code": "AUTH_REQUIRED",
  "message": "Authentication is required for this endpoint",
  "detail": "The request did not include a valid session token or Bearer token",
  "suggestion": "Please login at POST /api/auth/login to obtain a session token"
}
```

`detail` 和 `suggestion` **始终序列化**；没有额外上下文时为 `null` 而不是省略，客户端因此可以无条件解析四字段结构（OpenAPI 的 `ApiError` schema 将两者标为 nullable）。

限流遵循同一契约：超限的 `/api/...` 请求返回 `429 {"code":"RATE_LIMITED", "message":"Rate limit exceeded", "detail":"retry in Ns", ...}` 并带 `Retry-After` 头（滑动窗口，默认每个客户端 IP 每 60 秒 100 次请求；`OXO_FLOW_RATE_LIMIT_MAX` 和 `OXO_FLOW_RATE_LIMIT_WINDOW_SECS`（上限 86400）覆盖该预算，无效值或零值警告并回退默认值）。该限流器仅覆盖 `/api` 路径（包括未知 `/api/...` 路径返回的 JSON 404）：SPA 外壳（`/`）、`/assets/...`、静态文件（`/favicon.svg` 及其他 SVG）、SPA 深链以及所有其他非 API 路由（例如 `/ga4gh/wes/v1/...`）绝不计入，也绝不会收到 429 JSON。配置 `--base-path` 时检查前会剥离前缀，因此带前缀的 `/api/...` 请求仍被限流。

`POST /api/auth/login` 另有专门的暴力破解防护：每个 `(account, source IP)` 在 5 分钟内失败 **10 次**即锁定，在任何凭据检查之前返回同样的结构化 `429 RATE_LIMITED`（倒计时在 `detail` 中；登录处理器的错误元组无法附加 `Retry-After` 头）。按账户键控意味着密码喷洒无法锁定其他账户；成功登录重置计数器；`OXO_FLOW_DISABLE_RATE_LIMIT=1` 禁用所有限流器——API 限流器、登录暴力破解防护和专门的运行创建限流器（仅测试/开发使用）。

格式错误的输入也使用同一封装，绝不返回 axum 的纯文本拒绝：不符合端点参数的查询字符串返回 `400 INVALID_QUERY`，无法按端点 schema 反序列化的 JSON 请求体返回 `400 INVALID_BODY`——两者的 `detail` 都包含 axum 的解析消息，`suggestion` 都指向 `GET /api/openapi.json`。能反序列化但未通过处理器必填字段检查的请求体返回端点专用错误码（例如 `POST /api/runs` 缺少 `toml_content` 返回 `400 MISSING`）。客户端应依赖四字段封装，并将 `code` 视为提示；下文各端点章节列出每条路由可能返回的代码。

自类型化请求体迁移以来，每个 JSON 请求体都解析为类型化 schema，包括 `POST /api/runs/{id}/pause` 和 `POST /api/runs/{id}/resume` 的可选请求体（仍允许完全不发送请求体）。JSON 类型错误现在返回 `400 INVALID_BODY`，不再被静默视为省略：以前可容忍的形式——数字类型的 `from_rule`、非字符串 `reason`、非数组 `tags`——均被拒绝。必填字段在 schema 层仍保持可选，因此缺失时仍返回端点稳定的 `MISSING` / `MISSING_FIELD`，而不是通用请求体错误。唯一有意保留的例外是 `PUT /api/webhook.signature_scheme`：其反序列化仍为自由形式，因此非字符串值（包括显式 `null`，它不等同于省略）返回专用的 `400 INVALID_SIGNATURE_SCHEME`。

#### 数据库错误 {#database-errors}

依赖存储的路由分为两类响应，并有具名例外。这里的资源归属按当前发起请求的用户解析：

- **未初始化存储后端** → `503 {"code":"DB_ERROR","message":"Database not available"}`，由共享 `get_backend()` 门禁产生。运行端点则位于路由器层的 `503 RUNS_REQUIRE_STORAGE_BACKEND` 门禁之后。有三条路由有意在无存储时继续服务：`GET /api/audit` 返回 200 空页（不可能存在审计行），`GET`/`PUT /api/quota` 基于进程内限制和用量返回 200，`GET /api/health` 返回 200 且 `status: "degraded"`。
- **存储操作失败**（查询、插入、更新、删除）→ `500 {"code":"DB_ERROR","message":"Internal database error"}`，由共享 `db_err(context)` 映射器产生，并记录操作上下文。对于 `db_err`/`DB_ERROR` 生成的响应，底层驱动错误绝不回传给客户端。

这些默认行为有以下有意设置且由测试固定的例外：

- `500 AUDIT_WRITE_FAILED` 在 `detail` 中携带存储错误（见上文[审计持久性](#audit-durability)）：失败的写入正是调用方必须诊断的信息。
- `POST /api/users` 将插入失败映射为 `409 {"code":"DB_ERROR","message":"Failed to create user (duplicate username or invalid role)"}`；对于重复或无效账户，409 是已记录的用户侧契约。
- 取消操作无法解析其持久化集群行时，在 `unresolved_jobs[].reason` 中报告通用原因 `cluster resolution failed; the remote job could not be signalled`；驱动错误仅记录在服务端。
- 本地取消若无法读取持久化 PID（存储错误）不会返回 500：取消继续执行，并在 `unresolved_jobs` 中报告 `cluster_id: ""` 及原因 `process id lookup failed; the local process could not be signalled`；驱动错误仅记录在服务端。
- 运行报告的检查点读取不会失败：不可读检查点记录警告并贡献空失败数据（`failed_rules: []`）。

登录会话持久性遵循同样的划分：缺少后端时在凭据检查前返回 `503 DB_ERROR`；认证成功但会话/身份写入失败时返回 `500 DB_ERROR`（绝不会返回 200 并附一个无效令牌）。

凭据查询遵循同样的规则：解析 API 密钥（受保护路由、`/api/auth/me`、管理路由上的 `X-API-Key`）、会话或 SSE 票据用户角色时的存储失败返回 `500 DB_ERROR`——绝不是 `401`、`403` 或 `{"authenticated": false}`。只有真正未知或已撤销的凭据才会被作为未认证拒绝；已删除用户的 SSE 票据仍返回 `401 INVALID_TOKEN`。

当存储无法说明运行的当前状态时，服务器会失败关闭而非猜测：取消状态未知会中止启动、终止已启动的进程组，并在远程派发中拒绝启动或取消包装器——而 `finalize_run` 以其 compare-and-set 终态写入继续（那里的存储错误不能让已完成的运行永远停留在 running）。无法读取所有者行的终态广播会记录错误并跳过，而不是在无用户的情况下发出（见[服务器发送事件](#server-sent-events)）。输掉 compare-and-set 的取消或暂停/恢复会重新读取该行；若重读失败则返回 `500 DB_ERROR` 而不是捏造状态，且暂停/恢复让进程组保持当前状态（不发送 `SIGCONT`/`SIGSTOP`）。共享落地页读取将存储错误映射为 `500 DB_ERROR`——`owner: null` / `recent_run: null` 仅用于真正缺失的行。

---

## 启动服务器 {#starting-the-server}

```bash
# Mode 1: Personal (default) — SQLite, no auth, localhost
oxo-flow serve

# Mode 2: Team — auth enabled, network-facing
oxo-flow serve --mode team

# Mode 3: HPC — cluster-aware
oxo-flow serve --mode hpc

# Or via the standalone binary:
oxo-flow-web --mode personal -p 3000
```

---

## 系统与监控 {#system-monitoring}

### 健康检查 {#health-check}
```
GET /api/health
```
返回状态、版本、模式、运行时间、组件健康状态（数据库、文件系统、调度器、AI 提供商）、资源用量和许可证信息。

`components.database` 的探测有 **4 秒上限**：数据库不可达或连接池无法在此时间内提供连接时，端点仍返回 HTTP 200，并带有 `status: "degraded"` 和 `components.database.status: "error"`——不会让负载均衡器等待连接池的获取超时（修复前分区场景实测约 30 秒）。已经持有通往失联服务器的连接时，请求仍可能阻塞在 TCP 重传中；本端点无法限制这种情况。

在 `hpc` 模式下，检测到调度器后端时 `components.scheduler` 报告 `{"status":"ok"}`（与 `/api/hpc` 使用同一缓存探测）；其他模式或未安装后端时为 `null`。

设置 `OXO_FLOW_MASTER_KEY` 时 `components.ai_key_storage` 为 `"encrypted"`，否则为 `"plaintext"`。

提供商处于活动状态时 `components.ai_provider` 为 `{"status": "connected", "latency_ms": null}`；AI 关闭时为 `{"status": "disabled", "latency_ms": null}`——包括显式设置 `OXO_FLOW_AI_PROVIDER=disabled`、运行时禁用或没有解析到任何提供商。此固定设置优先于所有持久化层级：`~/.oxo-flow/ai_config.json`、平台配置文件和数据库保存的设置可以为其他提供商值提供凭据，但无法恢复已禁用的注册表。在此状态下，AI 端点返回结构化 `AI_NOT_CONFIGURED` 错误，不发起任何外部请求。配置更新遵循同一规则，但有一处区别：仅运行时的 `POST /api/ai/config` 返回 `409 AI_DISABLED_BY_ENV`（它没有持久化层级，拒绝是唯一诚实的响应），而持久化的 `PUT /api/ai/config/server` 和 `PUT /api/ai/config/user` 仍会保存其数据库行（200，`applied_to_runtime: false`）——前提是满足空密钥契约（需要密钥的提供商若没有可用的已存或请求密钥，返回 `400 AI_KEY_REQUIRED`）——设置页面保持可用，保存的配置在解除固定并重启后生效——但绝不会重新配置被固定的运行时。任何 Web 配置端点或启动层级都不会写入或清空 CLI 配置文件 `~/.oxo-flow/ai_config.json`：Web 重配置只持久化它的采样 `temperature` 字段（issue #1785）。`POST /api/ai/test` 返回 `success: false` 和 `provider: "disabled"`，不构造提供商也不建立连接（见下文 AI 端点）。

`components.engine` 报告服务器为运行而启动的引擎 CLI，启动时通过运行 `<binary> --version` 一次性解析：

```json
{
  "status": "ok",
  "components": {
    "engine": {
      "version": "0.38.1",
      "path": "/usr/local/bin/oxo-flow",
      "version_mismatch": false
    }
  }
}
```

当引擎的主次版本与服务器不同时，`version_mismatch` 为 `true`；运行将按引擎的语义执行，服务器日志会记录漂移警告并提示固定 `OXO_FLOW_BIN`。它是必填布尔值；探测失败时（二进制缺失或 `--version` 输出无法解析），整个 `components.engine` 对象为 `null`（而不是 `version_mismatch`），运行日志头仍保留版本记录。

### 系统信息 {#system-info}
```
GET /api/system
```
返回操作系统、架构、PID、运行时间和版本。**team/hpc 模式需要认证**（该端点在 v0.11 加固时移出匿名白名单）。

响应还包含 `engine`——与 `/api/health` 的 `components.engine` 相同。

### 运行时指标 {#runtime-metrics}
```
GET /api/metrics
```
返回实时资源指标：CPU%、内存（已用/总量/交换区）、活动工作流、CPU 数量和 `total_requests`——自进程启动以来被追踪的应用路由器处理的已完成 HTTP 请求数。每条 API 路由都被计数；在 `--base-path` 部署中，外层 `GET {base}/` SPA 外壳路由挂载在被追踪的路由器之外，因此不计数。它**不是**运行次数——运行总数请列出 `/api/runs`。**team/hpc 模式需要认证。**

### 审计日志 {#audit-logs}
```
GET /api/audit?days=7&page=1&per_page=50
```
返回分页的结构化审计条目：
```json
{
  "entries": [{ "timestamp", "user", "action", "resource", "result" }],
  "days": 7,
  "page": 1,
  "per_page": 50,
  "total": 128
}
```
`page` 默认为 1，`per_page` 默认为 50（最大 200）。**team/hpc 模式仅管理员可用**（审计范围覆盖所有用户的操作；personal 模式保留 localhost 信任模型）。

`user` 是操作者的规范 `users.id`，原样保存在每一行中——与会话和所有权列使用同一身份。数据库创建或引导账户的 id 是 UUID，环境密码提供的身份（`user`、`viewer`）和 personal 模式的 `default` 伪用户则直接使用用户名，因此结果集合法地混合两种形式。历史行绝不重写；需要人类可读标签时，通过 `GET /api/users` 将 UUID 解析为标签（仅管理员）。`result` 字段为 `success`、`failure` 或 `pending`（见下文写前说明）：`pending` 行表示审计意图已写入但从未终结的请求——进程在变更和结果写入之间死亡（或存储失败），因此它是该操作的审计记录。

#### 审计持久性 {#audit-durability}

被审计的写入都明确分类，该类别属于路由契约：

- **Required**——安全相关操作：认证尝试（`POST /api/auth/login`、登出、OAuth）、用户/角色管理（`POST /api/users`、`DELETE /api/users/{id}`）、机器密钥变更（`POST /api/auth/keys`、`DELETE /api/auth/keys/{id}`）、运行生命周期控制（`POST /api/runs` 及 `/{cancel,pause,resume,retry,resume-checkpoint,clean,apply-repair}`，以及委托给同一创建/取消处理器的 GA4GH WES 入口 `POST /ga4gh/wes/v1/runs` 与 `POST /ga4gh/wes/v1/runs/{id}/cancel`）、流水线删除和共享授权（`DELETE /api/pipelines/{id}`、`POST /api/pipelines/{id}/share`）、AI 提供商密钥变更（`POST /api/ai/config`、`PUT /api/ai/config/server`、`PUT /api/ai/config/user`）、集群连接密钥（`POST /api/clusters`、`DELETE /api/clusters/{id}`）、webhook 配置（`PUT /api/webhook`）和许可证上传（`POST /api/license/upload`）。无法写入该行时，请求**失败关闭**，返回 `500 {code: "AUDIT_WRITE_FAILED"}`，`detail` 携带存储错误，`suggestion` 给出补救措施。例外：本身已是服务端错误（5xx）的响应会被保留，因此未初始化存储后端的部署仍向客户端呈现已记录的 runs 领域 `503 RUNS_REQUIRE_STORAGE_BACKEND` 边界。
- **Best-effort**——信息性变更（AI 提供商调用，如翻译/解释/解读/优化/测试，DAG 编辑、聊天、流水线创建/更新/派生/回滚、模板写入、配额和事件票据请求）。写入失败记录为警告，请求正常返回。
- **不审计**——不改变任何状态、也不涉及安全相关动作的显式只读计算 POST：`POST /api/pipelines/{parse,validate,prepare,dag,format,lint,stats}`、`POST /api/plugins/validate`、`POST /api/data/{analyze,perceive,samplesheet/parse}`，以及确定性的运行报告渲染器 `POST /api/runs/{id}/report/{ask,visualize}`。中间件在写前意图之前即返回，因此它们既不写入 `audit_logs` 行，也不发出结构化 `audit` 事件。已保存流水线的读取 `POST /api/pipelines/{diff,export,search}` **会被审计**（best-effort）：它们解析已保存的流水线 id 并返回持久化的租户内容。`POST /api/data/reference` 和 `POST /api/data/verify` 也保持审计（best-effort），因为它们会探测主机参考基因组文件系统，或对用户文件启动 `verify-data` 子进程。AI 提供商调用（`/api/ai/*`、`/api/chat/*`）、SSE 票据签发（`/api/events/ticket`）、文件上传和 DAG 编辑命令保持审计：它们会把工作流内容发送给外部（可能计费）的提供商、签发凭证，或持久化真实状态。

**写前排序。** 审计行在处理器变更状态**之前**提交，并在操作后根据观察到的结果**终结**：对每个被审计的状态变更请求，中间件先持久插入 `result = "pending"` 的审计行，运行处理器，最后将同一行更新为 `success` 或 `failure`。因此，变更与结果写入之间的崩溃或存储失败会留下持久的 `pending` 行，而不是没有行——审计轨迹绝不会短于已提交的变更集合。合成的 `users` 种子与审计行在同一事务中提交，因此种子也不会在没有对应行的情况下残留。如果写前插入本身无法持久化，请求会退化为早先的排序（先运行处理器，再写行）——阻止头部写入的存储故障与处理器自身变更遇到的故障相同，下文失败关闭/保留 5xx 的契约不变。`pending` 行绝不会被清理器或恢复终结器重写——按设计它保持原样：持久记录请求在中途死亡且结果未知。应通过检查受影响资源来核对此类行，而不是假设任何一种结果。

REQUIRED 审计失败仍然**不会**回滚操作：流水线可能已经删除，运行重试可能已经启动，密钥撤销可能已经生效，账户可能已经存在。`500 AUDIT_WRITE_FAILED` 响应体说明操作“可能已经应用”，其 `suggestion` 要求调用方在重试前验证受影响资源（列出/检查它），因为盲目重试可能重复效果（例如第二次派生/删除资源或第二次运行）。按路由的含义：上文列出的每条 REQUIRED 路由都可能在应用变更**之后**返回此 500；应将 500 视为“状态未知”，而不是“什么都没发生”。

两个类别共用一个写入器（存储后端的 `record_audit_log`），通过具名的 `audit_required` / `audit_best_effort` 辅助函数调用；没有处理器直接写表。中间件为其处理的每次被审计变更发出结构化 `audit` 事件，包括数据库插入失败时，因此机器使用方仍能看到尝试。

成功登录是唯一由处理器自行负责的 REQUIRED 行：中间件只能看到认证前请求，会把该行错误归因于 `default` 伪用户，因此 `POST /api/auth/login` 自行记录规范 `users.id` 的行。该写入为 REQUIRED，所以存储损坏时成功登录返回同样的 `500 AUDIT_WRITE_FAILED`，而不是计算出的 200——这里的排序诚实性同样适用：会话在审计写入**之前**持久化，因此 500 表示可能已经为该账户签发会话令牌，尽管登录响应失败。重试前应验证会话状态。失败登录尝试仍是由中间件写入的 REQUIRED 行。许可证上传的元数据行保持 best-effort：中间件已经为 `POST /api/license/upload` 写入 REQUIRED 行。

#### 审计链导出与验证 {#audit-chain-export-verification}

每次审计写入（写前 `pending` 意图、终态终结和旧版处理器后写入）还会在**同一事务**中向仅追加的 SHA-256 哈希链追加不可变事件。链保存在 `audit_chain`（每个事件一行）和单行 `audit_chain_head` 游标（`seq`、`hash`）中；空链的 `seq = 0`，创世哈希为 64 个十六进制零。追加操作被串行化——SQLite 使用 `BEGIN IMMEDIATE`，PostgreSQL 对头行使用 `SELECT … FOR UPDATE`——因此并发写入时序列无缺口且单调。这是由构造保证的（锁就是串行化点）。PostgreSQL 实测证据来自单主机：两个实例（包括独立网络命名空间）生成字节一致的 40/70 事件导出，非对称分区和 `SIGKILL` 崩溃后链均可验证（[测试活动](https://github.com/Traitome/oxo-flow/blob/main/docs/superpowers/audits/postgres-two-instance-2026-11-26.md)）。独立物理主机、生产规模并发、介质损坏和跨主机时钟偏移仍未测量。`(audit_id, phase)` 唯一索引使重试终结幂等；首次终态结果生效，冲突的后续结果不追加任何内容。

可变的 `audit_logs` 行仍是列表/UI 界面。链不可变，保留每个事件的完整规范记录，因此事后删除或修改日志行会成为发现项，而不是无声丢失。

```
GET /api/audit/chain/export
```

**仅管理员可用**（personal 模式保留 localhost 信任模型）。返回规范、确定性的 `oxo-flow.audit-chain/v1` 文档：

```json
{
  "version": "oxo-flow.audit-chain/v1",
  "head": { "seq": 128, "hash": "…" },
  "events": [
    {
      "seq": 1,
      "audit_id": "5b7d0c81-…",
      "phase": "pending",
      "user_id": "user",
      "action": "POST /api/runs",
      "target": "/api/runs",
      "result": "pending",
      "metadata": null,
      "timestamp": "2026-11-25T10:00:00.000000Z",
      "prev_hash": "0000…0000",
      "hash": "…"
    }
  ],
  "audit_logs": [
    {
      "id": "5b7d0c81-…",
      "user_id": "user",
      "action": "POST /api/runs",
      "target": "/api/runs",
      "result": "success",
      "metadata": { "status": 200 },
      "timestamp": "2026-11-25T10:00:00.000000Z"
    }
  ]
}
```

`events` 按 `seq` 排序；`audit_logs` 是按 id 排序的完整快照。对象键按排序序列化，metadata 为规范 JSON，因此同一数据库状态的两次导出字节一致。对给定事件，`hash = sha256(canonical_event)`，其中规范事件是字段按键排序的 JSON 对象加上格式标签（metadata 规范化，排除 `hash`）；`prev_hash` 是前驱事件的 `hash`。

```
GET /api/audit/chain/verify
```

**仅管理员可用。** 在一个快照事务中读取已落库的链和审计行——就链追加而言保持一致；在 PostgreSQL READ COMMITTED 下，并发的账户删除级联可能落在普通 `SELECT` 之间，使未篡改的链出现瞬态 `MISSING_LOG_ROW`（见架构说明）——并返回 `{ok, events, head, findings}`。篡改是 **200** 响应且 `ok: false`，绝不是 HTTP 错误，但有一个已说明的例外：缺失/删除 `audit_chain_head` 行等结构性损坏无法表示，因此两个端点都返回 `500 DB_ERROR`（失败关闭；所有审计写入也会失败）。

篡改响应示例：

```json
{
  "ok": false,
  "events": 128,
  "head": { "seq": 128, "hash": "…" },
  "findings": [
    { "code": "MISSING_LOG_ROW", "seq": 96, "message": "audit_logs row '…' is missing (deleted after chaining)" }
  ]
}
```

发现码：`SEQ_MISMATCH`、`PREV_HASH_MISMATCH`、`HASH_MISMATCH`、`DUPLICATE_PHASE`、`INVALID_PHASE`、`CONFLICTING_TERMINAL`、`HEAD_MISMATCH`、`GENESIS_MISMATCH`、`MISSING_LOG_ROW`、`LOG_MISMATCH`、`UNCHAINED_LOG_ROW`、`DUPLICATE_LOG_ID`。未初始化存储后端时，两个端点都返回 `503 {code: "DB_ERROR"}`。离线验证器无法表示缺失的头：没有 `head` 字段的导出属于格式错误输入（`AUDIT_EXPORT_INVALID`，退出码 4）。

同一导出可通过 `oxo-flow audit verify <export.json>` **离线**验证（0 有效，2 无效/被篡改，4 格式错误并带具名错误 `AUDIT_EXPORT_INVALID`）——见 [`audit` 命令参考](../commands/audit.md)。

链提供的是本地完整性，而不是签名：能够一致重写所有事件和头的操作者可通过两个验证器。保存先前导出的文档才能使日后的大规模重写可见。不声称外部公证、法律合规或保密性。审计行随用户账户级联删除，而链事件保留，因此此类删除会显示为 `MISSING_LOG_ROW`（应结合账户删除记录审查）。

### 服务器发送事件 {#server-sent-events}
```
GET /api/events
Accept: text/event-stream
```
用于实时工作流执行事件的 SSE 流：终态事件（`run_completed`、`run_failed`、`run_cancelled`）以及逐规则事件（`rule_started`、`rule_completed`、`rule_failed`、`rule_skipped`——从引擎执行日志实时解析）。保活是 axum 的 15 秒注释 ping；客户端若落后于广播缓冲区，流会携带合成的 `{"type":"lagged","data":{"missed":N}}` 事件——看到时应重新获取运行状态。

**team/hpc 模式需要一次性的 `?ticket=`**，通过普通 Bearer 认证下的 `POST /api/events/ticket` 获取（EventSource 无法设置 Authorization 头；票据一次性使用、30 秒过期，取代过去放在 URL 中并可能泄露的会话令牌）。`POST /api/events/ticket` 返回 `{"ticket": "...", "expires_in_secs": 30}`。流按订阅者自己的运行过滤——管理员可见全部。事件带有 `user` 字段（所有者用户 id，系统级事件为 `null`）。运行范围事件仅投递给所有者用户：若服务器在运行终结时无法解析其所有者（读取 `runs` 行的存储错误，或该行已不存在），它会记录错误并跳过广播，而不是发出无用户（系统级）事件——所有者解析失败绝不会将可见性扩大到所有订阅者。`run_started` 事件的 `data.username` 字段早于规范用户模型，同时携带规范用户 id（为兼容线上格式而保留——应读取封装的 `user` 字段）。

`run_completed` 带有 `summary` 字段：从执行日志提取的 CLI 失效摘要——使本次运行的检查点记录失效的配置变更、规则定义编辑和输入集变更（无失效活动时为 `null`）。

服务器关闭时（SIGTERM/Ctrl+C）流结束：响应作为优雅 drain 的一部分关闭，因此 `EventSource` 在关闭时看到 `error`/close，而不是悬挂连接。客户端应在意外关闭后退避重连。

---

## 身份验证与授权 {#authentication-authorization}

### 登录 {#login}
```
POST /api/auth/login
Content-Type: application/json

{"username": "admin", "password": "admin"}
```
返回会话令牌、用户名和角色。

> **凭据由环境决定，而非硬编码。** 上例仅在 `OXO_FLOW_DEV_MODE=1`（接受 `password == username`）或设置匹配的环境密码时有效：`OXO_FLOW_ADMIN_PASSWORD`、`OXO_FLOW_USER_PASSWORD` 和 `OXO_FLOW_VIEWER_PASSWORD` 定义 admin/user/viewer 账户。缺少这些设置时登录返回 401——启动 `oxo-flow serve` 时请设置环境变量（见 [Web 系统架构](web-system-architecture.md)）。
>
> **身份在服务端固定：** 共享 user/viewer 密码绝不会签发或采用 `admin` 身份（或任何现有 API 创建账户）——`admin` 只能使用 `OXO_FLOW_ADMIN_PASSWORD` 登录，属于受管理账户的用户名需要该账户自己的密码。OAuth 身份使用命名空间（`<provider>:<name>`），绝不会与本地用户名冲突。会话保存登录时解析出的规范 `users.id`；角色查询仅按 id 匹配，用户行已不存在的会话（已删除用户、升级前的旧会话）返回 401。
>
> **会话寿命可由操作者调整：** 每个签发的会话（登录和 OAuth 回调）在 `OXO_FLOW_SESSION_TTL_HOURS` 小时后过期——默认 `24`，最小 `1`，上限 `8760`（一年）。未设置时保留历史 24 小时 TTL；无法解析或超出范围时警告并回退默认值。现有会话保留签发时的过期时间——该变量仅在会话创建时读取。

### 检查会话 {#check-session}
```
GET /api/auth/me
Authorization: Bearer <token>
```
返回 `{"authenticated": true, "username": "admin", "role": "admin"}` 或 `{"authenticated": false}`。
查询 `X-API-Key` 或会话时的存储失败返回 `500 DB_ERROR`——`{"authenticated": false}` 仅用于真正未知或已过期的凭据（以及没有存储后端的服务器）。

### 登出 {#sign-out}
```
POST /api/auth/logout
Authorization: Bearer <token>
```
在服务端撤销提交的会话——令牌立即失效，而不是等到配置的 TTL 结束。客户端应丢弃本地副本（成功时返回 `logged_out: true`）。撤销**失败关闭**：无法删除会话行时端点返回 `500 DB_ERROR`，而不是 `logged_out: true`，因此绝不会告诉客户端仍有效的令牌已经失效。令牌已经不存在（例如重复登出）是正常情况，仍成功。删除用户（`DELETE /api/users/{id}`）会级联删除该用户的会话和 API 密钥。

### 许可证状态 {#license-status}
```
GET /api/license
```
返回许可证类型、有效期、商业使用标志和联系信息。

### 上传许可证 {#upload-license}
```
POST /api/license/upload
```
personal 模式外仅管理员可用；请求体上限 64 KiB。原始内容**不会存储**——审计轨迹只保存其大小和 SHA-256（端点尚未激活许可证；目前没有许可证格式或验证机制；无论是否上传，`GET /api/license` 都报告内置学术许可证）。

### 用户（管理员） {#users-admin}
```
GET    /api/users          # List users (admin only)
POST   /api/users          # Create user
DELETE /api/users/{id}     # Delete user
```

---

## 流水线生命周期（v0.8 `/api/pipelines/*`） {#pipeline-lifecycle-v08-apipipelines}

> v0.8 之前的 `/api/workflows/*` 端点已不在源码中——运行中的服务器只公开下面的 `/api/pipelines/*` API。

### 解析 {#parse}
```
POST /api/pipelines/parse
Content-Type: application/json

{"toml_content": "<workflow TOML>", "format_version": "1.0"}
```
返回结构化流水线：`pipeline_id`、`name`、`version`、`rules`（含摘要）、`dag`（节点+边）、`stats`。纯函数，零副作用。

### 验证 {#validate}
```
POST /api/pipelines/validate
Content-Type: application/json

{"toml_content": "<TOML>", "base_dir": "inputs"}
```
端点读取 `toml_content`（必填）和 `base_dir`；此处不解析 `pipeline_id`——请发送已存 TOML 本身。`base_dir`（可选，用于缺失输入、相对输入存在性诊断和符号链接输出检查）必须是相对于工作区的路径：空字符串、`.`/`./`、末尾 `/`、绝对路径、包含 `..` 的路径分量和 NUL 字节都会被 `400 INVALID_BASE_DIR` 拒绝（目录不必存在）；它在当前用户工作区内解析，并沙箱于租户根目录：`workspace/users/<user>/` 下任何符号链接分量（即使目标仍在根目录内）或规范目标落在根目录之外都会被拒绝，而不存在的相对路径仍可接受。提供 `base_dir` 时，它会在格式验证之前安装到解析后的工作流上（issue #1671），因此 W020 输入存在性诊断、本端点的 `missing_inputs` 列表与 `W046` 符号链接输出检查都相对于它解析。不提供 `base_dir` 时，`missing_inputs` 与 `W046` 不进行文件系统探测（每个未解析的具体输入都会列在 `missing_inputs` 中），而共享验证器的 W020 回退到服务器进程工作目录。`missing_inputs` 使用与 CLI `validate --json` 相同的核心分类（issue #1677）：可选规则、零 scatter 扇出规则、有效普通 glob、计划生产的输入和已绑定通配符实例遵循 CLI 语义，因此两个表面在相同有效基础目录下结果一致。

返回与 CLI 形状一致的验证封装（issue #81）。本例中某规则声明 `input = ["reads.fastq"]`，请求设置 `base_dir: "inputs"`：

```json
{
  "valid": true,
  "errors": [
    {
      "code": "W020",
      "message": "input file 'reads.fastq' does not exist",
      "rule": "align",
      "suggestion": "verify the file path relative to the workflow directory or ensure it is generated upstream"
    }
  ],
  "rules": 2,
  "dependencies": 1,
  "missing_inputs": ["reads.fastq"],
  "warnings": [
    {
      "code": "W001",
      "message": "workflow has no description",
      "rule": null,
      "suggestion": "add description = \"...\" to the [workflow] section"
    },
    {
      "code": "W046",
      "message": "declared output 'refs/reference.fa' of rule 'stage_ref' is a symlink with absolute target '/data/genome/ref.fa' — ...",
      "rule": "stage_ref",
      "suggestion": "replace the symlink output with a regular file (copy or reflink the target); ..."
    }
  ]
}
```

- `valid` —— 未报告错误级诊断时为 `true`。
- `errors` —— 来自共享格式验证通道的 `ValidationError` 数组：阻塞性 `E*` 诊断，以及该通道发出的警告级诊断（例如绝对路径 `W017`/`W018` 与缺失输入 `W020`）。W020 来自共享验证器，而不是本端点的 `missing_inputs` 通道，因此同一路径可能同时出现在两者中；提供 `base_dir` 时它遵循请求的 `base_dir`（issue #1671），否则回退到服务器工作目录。警告级条目不会使 `valid` 变为 false。TOML 语法错误会返回 `valid: false`，并带单个 `PARSE_ERROR` 条目及其从 1 开始的 `line`。
- `rules` —— 声明的 `[[rules]]` 数量。
- `dependencies` —— 各规则声明的 `depends_on` 条目总数。
- `missing_inputs` —— 经 `{config.*}` 展开的声明输入字符串，没有任何规则生产且相对于 `base_dir` 未找到；这些值不会加上 `base_dir` 前缀。分类与 CLI `validate --json` 共享（issue #1677）：被 `when` 关闭的规则、零 scatter 扇出规则和可选规则会被跳过；语法有效的 shell glob 输入会被跳过，而格式错误的 glob 仍会列出；仅当声明的样本域永远无法绑定时才会列出通配符模板，且已声明样本域时，具体实例通过与 dry-run 相同的展开/就绪通道物化；生产者匹配使用共享的展开生产者集合；条目按首次出现顺序去重——见 [validate](../commands/validate.md)。
- `warnings` —— 来自共享 lint 通道的非阻塞 `ValidationError` 条目（`W*` 最佳实践发现，例如 `W001`），以及当提供 `base_dir` 时本端点相对于它检查出的 `W046` 符号链接输出警告（已存在的声明输出是绝对或 `..` 符号链接）。警告绝不影响 `valid`。

每个 `ValidationError` 序列化 `code`、`message`、`rule`（`string | null`）和 `suggestion`（`string | null`），另有两个缺席时省略的可选字段：`coercion_rule`（可修复 BioTypes 违规的合成转换命令，issue #1322）和 `line`（从 1 开始的 TOML 行号，仅在 `PARSE_ERROR` 时设置）。

### 准备 {#prepare}
```
POST /api/pipelines/prepare
Content-Type: application/json

{"toml_content": "<TOML>", "resolve_wildcards": true, "apply_defaults": true}
```
展开通配符、解析环境。返回 `pipeline_id`（标识所准备计划的生成 UUID；不持久化）、`expanded_rules_count`、`wildcard_combinations`、`environment_setup_cmds`。

### 构建 DAG {#build-dag}
```
POST /api/pipelines/dag
Content-Type: application/json

{"toml_content": "<TOML>"}
```
以结构化 JSON 返回 `{ nodes, edges, parallel_groups, critical_path, metrics }`。端点读取内联 `toml_content`；此处不解析 `pipeline_id`（不同于 `POST /api/ai/optimize`、`diff` 和 `export`）。

### 格式化 {#format}
```
POST /api/pipelines/format
Content-Type: application/json

{"toml_content": "<TOML>"}
```
返回规范 TOML 格式。

### Lint {#lint}
```
POST /api/pipelines/lint
Content-Type: application/json

{"toml_content": "<TOML>"}
```
返回与验证（Validate）相同的 `ValidateResponse` 封装，其中 `valid: true`、`errors` 为空，lint 级发现（例如缺少描述）位于 `warnings`；`rules` 和 `dependencies` 为 `0`，`missing_inputs` 为空。

### 统计 {#stats}
```
POST /api/pipelines/stats
Content-Type: application/json

{"toml_content": "<TOML>"}
```
返回流水线汇总统计。

### 差异 {#diff}
```
POST /api/pipelines/diff
Content-Type: application/json

{"toml_a": "<TOML A>", "toml_b": "<TOML B>"}
```
返回结构化差异：`{ diffs: [{ path, category, description, severity }] }`。

### 导出 {#export}
```
POST /api/pipelines/export
Content-Type: application/json

{"toml_content": "<TOML>", "format": "docker|singularity"}
```
生成 Dockerfile 或 Singularity 定义。`format` 必须为 `docker` 或 `singularity`（省略时默认 `docker`）；其他值返回 `400 INVALID_FORMAT`——绝不会静默回退为 Dockerfile。

### 列出/保存/获取/更新/删除 {#list-save-get-update-delete}
```
GET    /api/pipelines              # List pipelines (most recent first, up to 100)
POST   /api/pipelines              # Save new pipeline
GET    /api/pipelines/{id}         # Get pipeline with TOML content
PUT    /api/pipelines/{id}         # Update pipeline
DELETE /api/pipelines/{id}         # Delete pipeline
POST   /api/pipelines/search       # Search by name, tags, content
```

#### 可见性策略 {#visibility-policy}

每个列表、读取和写入路由都调用一个导出的谓词——`domains::workflow::visibility::can_read_pipeline`（在工作流领域根重新导出）处理读取，并用 `can_write_pipeline` 处理变更。策略明确且经过测试：

- **所有者：** 流水线始终对其 `user_id` 所有者可见。
- **共享（“template”）：** `visibility = "workspace"` 使流水线对所有登录用户可见。personal 模式只有单个 `default` 伪用户，因此其中每条流水线都只是“自己的”。
- **其他租户：** 另一租户的 `private` 或 `link` 流水线不可见。`link` **不是**读取授权——它用于让所有者签发共享令牌，授权 `GET /api/share/{token}` 和 `POST /api/pipelines/import` 的是令牌（而非此谓词）。
- **管理员覆盖：** 管理员可见所有租户的流水线（并且与以前一样可修改）。这是已记录的管理例外。
- **已删除：** 删除是硬删除（两个存储后端都移除该行）；已删除流水线对所有人不可见——包括管理员——每次读取均返回 `404`。
- **未知可见性值**按 private 失败关闭。

列表和搜索路由使用该谓词过滤；读取/写入路由在谓词返回 false 时返回 `404`——绝不是 `403`——从而无法探测其他租户流水线的存在。覆盖路径包括 `GET /api/pipelines`、`POST /api/pipelines/search`、`GET`/`PUT`/`DELETE /api/pipelines/{id}`、两个修订路由、回滚、派生、共享、带 `pipeline_id` 的 `POST /api/runs`、带 `pipeline_id` 的 `POST /api/ai/optimize`，以及解析已存 id 的 `POST /api/pipelines/diff`/`export`。上述所有返回 404 的读取/写入路径都使用同一响应体——`{"code": "NOT_FOUND", "message": "Pipeline {id} not found", ...}`——由一个共享加载器构造；运行准入保留其已记录的 `PIPELINE_NOT_FOUND` 代码，但消息相同。

有意豁免的路径：共享落地页和导入路由通过共享令牌授权；`/api/templates` 库是全局共享资源，其行没有租户可见性列（写入仍仅限所有者/管理员）；DAG 编辑端点只操作调用方提供的 TOML，绝不操作已存流水线。

流水线的 `version` 始终从已存 TOML 的 `[workflow] version` 键派生——TOML 是唯一事实来源。POST/PUT 中显式的 `version` 字段会被忽略（绝不存储），因此内容带 `version = "1.2.3"` 的保存会在下一次 GET 报告 `1.2.3`；更新内容但不动 `[workflow] version` 时，报告的版本也会相应更新。这与 CLI 一致：磁盘文件决定版本。

#### 乐观并发（`ETag` / `If-Match`） {#optimistic-concurrency-etag-if-match}

每条流水线行都有单调递增的已存 `revision`：创建时为 `1`，每次成功写入（PUT 或回滚）恰好加一。它有意区别于 TOML `version`——不改动 `[workflow] version` 的内容编辑仍会推进令牌，因为令牌检测的是写入，而不是语义发布。它不是 JSON 请求体字段，而是作为强 HTTP 验证器传输，以保持响应契约向后兼容：

- `GET /api/pipelines/{id}`、`POST /api/pipelines`（创建）、`PUT /api/pipelines/{id}` 和 `POST /api/pipelines/{id}/rollback` 返回 `ETag: "<revision>"`（例如 `ETag: "7"`）。
- 要进行条件写入，在 `If-Match` 中回显该值：

```
PUT /api/pipelines/{id}
If-Match: "7"
Content-Type: application/json

{"toml_content": "<TOML>"}
```

compare-and-swap 在存储后端中是原子的——单条 `UPDATE ... WHERE id = ? AND revision = ?` 并通过受影响行数保护，SQLite 和 PostgreSQL 的 `StorageBackend` 均如此实现——而不是先读后写的竞态。过期验证器不改变任何内容，并返回：

```
HTTP/1.1 409 Conflict

{"code": "PIPELINE_VERSION_CONFLICT",
 "message": "Pipeline <id> was modified by another writer",
 "detail": "expected revision 7 but the stored revision is 9",
 "suggestion": "Re-read GET /api/pipelines/<id> for its current ETag and retry with If-Match: \"9\"."}
```

成功的 PUT 返回 `200`，带有响应体和**新** `ETag`。省略 `If-Match` 会保留历史上的无条件更新以向后兼容（已存 revision 仍推进，因此后续条件写入者能检测到中间写入）；关心丢失更新的客户端应始终发送它。`POST /api/pipelines/{id}/rollback` 遵循同一契约。格式错误的验证器——非整数、零、负数、弱 `W/"7"` 形式、多令牌列表或 `*`——返回 `400 INVALID_IF_MATCH`，不会被静默忽略。

Web 编辑器是条件写入方：它记录 `GET /api/pipelines/{id}`、`POST /api/pipelines` 和 `PUT /api/pipelines/{id}` 返回的 `ETag`，每次更新都将其作为 `If-Match` 发送，并在每次成功响应后用新的 `ETag` 更新已保存的验证器（未打开已保存流水线的编辑器不发送该头）。`409 PIPELINE_VERSION_CONFLICT` 会在编辑器中显示服务端消息和建议，并提供**重新加载最新版本**操作——重新读取流水线及其当前 `ETag`，使下一次保存以新头为条件，而不是覆盖并发编辑。

---

## 执行与运行 {#execution-runs}

### 创建运行 {#create-run}

> **数据库后端：** 运行记录持久化和生命周期路由使用统一的 `StorageBackend`，提供 SQLite 和 feature-gated PostgreSQL 实现。CI 通过对真实 PostgreSQL 容器冒烟验证 schema 引导和核心 CRUD；2026-11-05 的一次历史运行还通过了完整契约往返和 554 个 Web 测试（不是当前 CI 证据）。[2026-11-26 测试活动](https://github.com/Traitome/oxo-flow/blob/main/docs/superpowers/audits/postgres-two-instance-2026-11-26.md)在单主机上测量了两个实例、分区、连接耗尽、正常/崩溃重启和按用户配额；独立物理主机、生产规模、逐查询超时和介质损坏仍未验证。运行门禁与后端无关：如果完全未初始化存储后端，这些端点返回 `503 {"code": "RUNS_REQUIRE_STORAGE_BACKEND", "message", "detail", "suggestion"}`。
>
> 若没有下文租户边界，不得将 Team/HPC 执行暴露给不可信工作流作者。每次运行的执行边界沿四个维度加固 Web 启动路径：子进程环境使用允许列表，因此服务端密钥（`DATABASE_URL`、`OXO_FLOW_MASTER_KEY`、提供商/MCP 凭据）绝不会进入租户编写的规则 shell；Linux 上操作者全局的 `RLIMIT_CPU`/`RLIMIT_NPROC` 上限与现有 `RLIMIT_DATA` 一起生效；可选 `OXO_FLOW_WEB_SANDBOX=landlock` 模式安装内核 Landlock 规则，使启动的进程树只能访问本次运行自己的工作目录和显式授权集合（其他租户工作区、服务器数据库、操作者 `$HOME`、`/proc`、`/etc` 均被内核拒绝；内核 6.7+ 还拒绝 TCP bind/connect）；可选 `OXO_FLOW_WEB_ISOLATION=userns` 模式在每次运行的用户+PID 命名空间中运行 CLI（内部为 root，外部为服务器 uid；私有 `/proc`；运行无法看到或向主机/同级租户进程发送信号——主机侧信号仍可送达，这正是取消的工作方式）；可选 `OXO_FLOW_WEB_ISOLATION=cgroupv2-uid` 原型组合每次运行的 cgroup、保留池中专用 uid 和工作目录/tmpdir 限制，使租户的内存峰值在其自己的 cgroup 内计费并被 OOM 杀死，其他租户的工作目录不可达（需要 root 服务器——见组合章节）。这些强制措施**均为可选且仅限 Linux**——所有模式关闭时，猜测其他租户绝对路径的工作流仍可读写它，[租户隔离与运行沙箱](#tenant-isolation-and-the-run-sandbox)中的残余矩阵准确列出仍未强制的事项。应将该边界视为真实但有条件，而非完整。

```
POST /api/runs
Content-Type: application/json

{"toml_content": "<workflow TOML>", "max_jobs": 4, "dry_run": false, "keep_going": false, "pipeline_id": "<uuid>", "cluster_id": "<cluster-id>", "samples": ["S1", "S2"], "targets": ["rule_name"], "include_files": {"envs/clinical/pixi.toml": "[env] ..."}, "config_overrides": ["min_quality=30"], "allow_protected_drift": false}
```
`toml_content` 是工作流源（必填——运行由它创建，而不是由已保存流水线创建）；`max_jobs`、`dry_run`、`keep_going`、`pipeline_id`、`cluster_id`、`samples`、`targets`、`include_files`、`config_overrides` 和 `allow_protected_drift` 都是顶层字段（不嵌套在 `config` 对象中）。在 `personal` 模式之外，`viewer` 角色对持久化工作流和运行资源只读（运行变更、包括回滚/派生/共享/导入在内的流水线和模板 CRUD、multipart 文件上传以及计费 AI/聊天端点返回 `403 ACCESS_DENIED`；viewer 仍可管理自己的 API 密钥、SSE 票据，并通过 `PUT /api/ai/config/user` 设置个人 AI 偏好），且 `pipeline_id` 必须能被当前发起请求的用户读取。这种扁平形状就是类型化 `CreateRunRequest` schema——OpenAPI 规范将它声明为端点的 `requestBody`，处理器精确解析该类型，因此规范、服务器和 TypeScript 客户端保持同步。返回 `{ run_id, status: "queued", estimated_resources, execution_plan }`。

`execution_plan` 和 `estimated_resources` 从**解析后的**工作流派生，而非仅从 `toml_content` 派生：提供 `include_files` 时，源文件写入 `workflow.oxoflow` 旁，并通过执行器使用的同一 `from_file` 路径加载，然后构建计划。因此 `[[include]]` 贡献的规则——以及基线位于 include 中的规则级 `extends`——会出现在报告的计划和资源估算中。没有暂存源文件时，与以前一样使用单文件解析。暂存 include 贡献的 BioType 违规仍保留稳定的 `400 TYPE_CONTRACT_VIOLATION` 代码。

准入还运行 CLI 的计划期 [E005](glossary.md#diagnostic-codes) 未定义配置门禁：规则引用未定义的 `{config.<key>}`——无论出现在命令、`script`、输入/输出/日志路径、`output_pattern`、`benchmark`、hook、`when` 条件还是环境规范字段中（内联 `environment`、`[env_groups.<name>]`、`[defaults] environment`；issue #1718）——都会在写入任何运行行之前被拒绝，并返回与 CLI `run`/`dry-run` 预检相同的 `400 {"code":"RUN_ERROR","message":"workflow references undefined config variables …"}`。门禁在应用 `config_overrides` **之后**评估**解析后的**配置（include 已合并），因此通过覆盖提供的键（或在 `[config]` 中声明、或由模块默认提供）能满足引用并允许运行——与启动的 CLI 一致，否则 Web 已持久化运行后 CLI 才拒绝。与其他所有准入门禁一样，它失败关闭：不会留下幽灵 `queued` 行或孤立 `runs/<uuid>/` 目录（见下文失败关闭说明）。同一门禁还会拒绝无效的 `when` 条件（E018 裸标识符、W030 格式错误的 `regex_extract(...)`、W048 格式错误的 `json_value(...)`），标题为 `workflow has invalid when conditions — fix before running …`；非数值的 `len(config.<key>)` 比较（W029）仅限 lint，绝不阻止准入。

同一准入流程还应用 CLI 计划期 **E024** 门禁：规则在其表面上无法绑定的引擎保留占位符会被拒绝，返回 `400 {"code":"RUN_ERROR","message":"workflow references engine-reserved placeholders with no binding …"}`，且发生在任何运行行写入之前。该谓词与 CLI `run`/`dry-run` 预检使用**相同**的核心检测器（`oxo_flow_core::format::reserved_placeholder_findings`），并像 CLI 一样在解析后的配置上求值。诊断类别包括：没有 `log =` 的 `{log}`/`{log[0]}`（即使声明 `log =`，所有 N > 0 的 `{log[N]}` 也会被拒绝）、没有内存声明的 `{memory}`、位于 transform combine shell 之外的 `{chunks}`，以及没有任何来源可提供的 `{values.<name>}` 引用（没有声明的 `[[values]]` 表、pair/group metadata 列或 `sample`/`group`、`input_groups` 键，或真实使用方上发现的 `output_pattern` 通配符；scatter 变量只绑定其裸形式，`envvars`/字符串参数/`benchmark` 表面绝不接收命名空间展开——应使用无歧义的命名空间形式；没有声明表的裸 `{name}` 保持字面量，因为它可能是合法的 shell 花括号程序）。扫描的表面与执行期门禁一致：shell / 脚本路径 / 生命周期 hooks / `log` / `benchmark`、transform map shell 和 combine shell、仅在 map 路由命令插值该模式（`{input}`、`{input[i]}`、`{input.key}`）时的输入模式、仅在渲染命令使用 `{params.<key>}` 时的字符串参数、每个 `envvars` 值和每个输出路径。fan-out 实际绑定的保留样式名称（`scatter = { variable = "log", … }`、名为 `log` 的 `[[sample_groups]]` metadata 列、`[[values]]` 表）不会被标记——展开记录的逐实例绑定是模型的一部分，且只有规则 fan-out 的**每个**组合都绑定它时才豁免（只在部分 `[[sample_groups]]`/`[[pairs]]` 条目声明的列不豁免）。已记录的 `[engine] strict_placeholders = false` 逃生舱与 CLI 完全一致地生效（允许工作流，启动的 CLI 按字面令牌执行）。例外是输出路径中的裸 `{log}`/`{memory}`/`{chunks}`/`{threads}`/`{effective_threads}`/`{effective_memory_mb}`/`{input}`/`{output}`：输出路径门禁无条件运行，因此即使有逃生舱，准入也会拒绝，运行不会启动。完整范围见 [`validate`](../commands/validate.md)。

准入还评估工作流的 **metadata 契约**（`[workflow.metadata_schema]` 加 `metadata_file` 表，issue #1368），使用与 CLI `validate` / `dry-run` / `run` 预检**相同**的核心评估器、相同的解析并应用覆盖后的配置、按作者原始形式（准入没有 `--samples` 过滤——正是 CLI 预检记录的评估点）。错误发现会使运行被拒绝，返回 `400 {"code":"RUN_ERROR","message":"metadata contract failed: N errors …"}`，且发生在任何运行行、配额预留或工作目录存在**之前**——遵循 E005/E024/BioType 门禁已有的先于写行原则，因此错误表格不再消耗配额并在启动的 CLI 内部才失败。`detail` 每行携带一个发现（`error [META-003] row 2 column 'sample' id 'S1': …`），按评估器规范的 `(code, row, column, id)` 排序——与 `validate --json` 在 `metadata` 数组中报告的元组及顺序完全相同——`suggestion` 指出 `[workflow.metadata_schema]` 逃生舱。警告发现（`coverage = "warn"`，或无 schema 的表格——后者只能警告）被记录，运行继续，与 CLI 一致。契约针对暂存在工作流**旁**的表格判断：通过 `include_files` 提交该表（键为声明的 `metadata_file` 路径），以便准入读取。未暂存或不可读的表格绝不会进入契约门禁：解析工作流加载失败关闭，返回 `400 RUN_ERROR` 并指出文件，然后才进行任何持久化——准入绝不猜测无法读取的表格。准入不自行计算或存储 `metadata_digest`；引擎在检查点中为每次运行记录规范摘要（`provenance verify` 会报告）。没有 metadata 的工作流评估为空结果——该门禁是 no-op，不增加 I/O 或新错误路径。

有效工作流（include 已合并、`extends` 已解析）还会持久保存在运行工作目录的 `.oxo-flow/resolved-workflow.oxoflow`。重试、检查点恢复（配额预算）、`/dag-status`、`/status`、`/instances` 和 `/protected-drift` 都加载该快照——单文档运行回退到宿主文档——因此暂存 include 的运行报告、预算和重新执行的都是 CLI 执行的同一计划。宿主 TOML 保留在 `pipeline_snapshot` 中用于显示。快照在 `apply_defaults` 运行**之前**序列化，因此环境规范（`[env_groups]`、`[defaults] environment`、内联 `environment`）中的 `{config.*}` 占位符保持未展开，配置值——包括声明为 `sensitive = true` 的 `[config]` 条目——绝不会被固化进持久化产物；启动的 CLI 针对同一配置解析它们。快照还会省略引擎计算的 `config.paired_pairs_list` 和 `config.paired_pairs_count` 键——在 `[config]` 中声明它们会在加载时被拒绝（见 [`[config]`](workflow-format.md#config-configuration-variables)）——重新加载时会从序列化的 `[[pairs]]` 重新推导这两个键。

运行创建消耗专门的 #213 启动预算：`OXO_FLOW_RUNS_RATE_LIMIT` 次/分钟，按**当前身份**计（默认 5；`0` 禁用限流器）。预算以认证后的 `users.id` 为键（personal 模式为 `default` 伪用户），独立于上述按 IP 的请求限流器。超预算时，尝试在任何工作流解析或进程启动之前被拒绝，返回 `429 {"code": "RUN_RATE_LIMITED", "message": "… retry in Ns", "detail": "Allowance: N runs per minute …"}`；与所有 `ApiResult` 错误一样，它不带 `Retry-After` 头——倒计时在 `message` 中。最旧的已计数尝试超过 60 秒后，滑动窗口补充额度。重试和检查点恢复消耗相同预算（见[智能重试](#smart-retry)）。

启动执行器之前，运行将当前用户上传的文件（`POST /api/files` → `workspace/users/<user>/inputs/`）暂存到运行工作目录，使 `metadata_file` 和相对输入路径与 CLI 上的解析方式一致。工作目录中已存在的文件绝不会被覆盖。

运行创建在执行器启动**之前失败关闭**。启动前暂存无法完成的创建请求返回非 2xx，而不是在缺少源文件的情况下启动运行，并进行补偿，使幽灵 `queued` 行无法存活：

- 无法落地工作流源、`workflow.oxoflow` 旁任何 `include_files` 条目或有效解析工作流快照时，返回 `500 {"code": "RUN_ERROR", "message": "Failed to materialize …"}`；无法暂存上传输入时，返回 `500 {"code": "RUN_ERROR", "message": "Failed to stage uploaded inputs for run <id>"}`。
- 出现任一此类失败时，处理器释放已准入的启动预留，删除刚插入的运行行，并移除运行工作目录——因此失败的准入不留痕迹。同一补偿覆盖集群解析路径：无法加载的 `cluster_id`（`500 DB_ERROR`）或解析后没有启用集群（`404 CLUSTER_NOT_FOUND`）也会删除行和工作目录，而不是留下永远不会执行的幽灵 `queued` 运行。（SQLite 启动恢复只扫描 `running`/`paused` 行；否则从未启动的 `queued` 行将不可达，这就是删除该行而不是遗留它的原因。）
- 只有工作流、其 include、解析快照、暂存输入和运行行都已持久提交后才会启动进程，因此客户端绝不会看到一个工作目录不完整的运行返回 `2xx`。并发创建中失败的一方仍返回 `409` 且不留痕迹（见上文已保存流水线槽位规则）。

每条运行行还携带**所有者租约**（`owner_instance`、`heartbeat_at`）：执行器守卫在认领时（启动前暂存之前）创建，并移入启动任务；进程每 10 秒续租。任何实例均可终结所有者为 90 秒静默的活跃运行（每 30 秒扫描）。没有执行器任务的 `queued` 行没有心跳，因此启动前步骤失败不会永远钉住它。孤运行的工作目录可访问且包含包装器 `.exit-code` 记录、且记录时间晚于**本次**运行的 `started_at` 时，运行归因于该结果（0 对应 `completed`）；否则标记为 `failed`。只有 `running` 行会根据记录归因（绝不可能是 `queued` 或 `paused`），且只有终态写入成功后记录才被移除——写入失败会在下次扫描重试并保留结果；重用前驱工作目录的重试/恢复运行不会继承其结果，因为每次本地启动都会先清除记录。进程绝不会回收自己仍在监控的行，但会回收自己不再监控的行；租约迁移前写入的行（NULL owner）不被回收——滚动升级不会误分类旧实例的活跃运行。实测 `kill -9` 幽灵行现在约 90–120 秒自动协调；数据库分区时，比 TTL 更长的租约无法续租，因此另一实例可能先终结该运行。租约比较假设时钟大致同步（已测量单主机）。`/api/health` 将数据库探测限制为 4 秒、PostgreSQL 每次连接池获取限制为 5 秒，因此损坏的数据库会在数秒内显示为 `degraded` / `500 DB_ERROR`，而不是 30 秒挂起；已经持有通往失联服务器的连接时，请求仍可能阻塞在 TCP 重传中。

`pipeline_id`（可选）只将运行与已保存流水线**关联**——TOML 仍来自 `toml_content`。通过此端点创建的每次运行，无论来自已保存流水线还是临时输入，都有自己不可变的工作目录（`workspace/users/<user>/runs/<run_id>/`）：工作流快照、`include_files`、暂存输入、检查点、日志和输出均在其中，绝不与另一次创建共享。运行的 `pipeline_snapshot` 列保存创建时使用的精确 TOML，因此之后编辑已保存流水线不会改变现有运行执行的内容或 `provenance verify` 审计的内容。

已保存流水线的运行按每条流水线**同时只允许一个活跃运行**准入：当该流水线已有运行处于 `queued`/`running`/`paused` 时，第二次 `POST /api/runs` 返回 `409 RUN_NOT_TERMINAL`；终态（completed、failed、cancelled）运行释放槽位。槽位按流水线全局共享，而非按用户：`workspace` 共享流水线在所有读者中只允许一个活跃运行，因此所有者的运行活跃时，另一身份的创建也返回同样的 409。由 `shared_pipeline_slot_is_global_across_identities` 固定。这取代了旧版跨重跑复用检查点的行为：新创建会执行整条流水线。检查点驱动的部分重新执行请使用[重试](#smart-retry)（`POST /api/runs/{id}/retry`，在前驱运行工作目录中重新执行）或 `POST /api/runs/{id}/resume-checkpoint`——它们是现有运行谱系的显式延续，而不是新的运行历史。临时运行由唯一工作目录隔离，可以并发。格式错误或未知流水线 id 会被拒绝（`400 INVALID_PIPELINE_ID` / `404 PIPELINE_NOT_FOUND`）。

**类型化工作流准入限制：** 直接提交的类型化工作流由与 CLI 预检相同的核心 BioType 验证器检查。类型声明从解析的 TOML 结构化检测，包括 `[types.*]` / `[rules.types]` 等表形式和 `types = { ... }` 等内联形式。Web 准入层将 `workflow.oxoflow` 和所有 `include_files` 源暂存到磁盘，再通过规范 `from_file` 路径重新解析（与 CLI 预检相同的机制），并对合并后的配置运行 `validate_workflow_types`。这覆盖具有本地 include 图的类型化工作流及类型化 include。`config_overrides` 在 DAG 构建和 `validate_workflow_types` 运行**之前**，通过 CLI 预检使用的同一组共享 `oxo-flow-core::config` 辅助函数解析并应用于准入图——因此路由依赖被覆盖 `{config.*}` 值的工作流，按 CLI 后续执行的同一解析图准入。无法解析的 include（`repo = ...` git include、缺失文件）由规范解析器返回 `400 {"code":"RUN_ERROR"}`——而不是笼统的类型化准入拒绝。只有宿主工作流和通过 `[[include]]` 到达的本地暂存源参与该检查；无关暂存资源被忽略。

执行标志会转发给 CLI 执行器：

- `dry_run: true` 启动预览子命令（`oxo-flow dry-run`）——不执行任何操作；日志显示预期计划。集群（`cluster_id`）运行以相同方式将该 flag 带入远程包装器命令：远程命令变为 `oxo-flow dry-run --json workflow.oxoflow --workdir .`（附带样本/目标过滤与配置覆盖，且不带任何仅运行 flag）。
- `max_jobs` 在此端点默认 **4**（CLI flag 本身默认为 1）：省略 `max_jobs` 时仍以 `-j 4` 启动 CLI——本地如此，远程包装器也如此——资源估算也采用该值；`0` 表示自动（由展开后的 DAG 与主机 cgroup 感知的 CPU 数建议的并发宽度），`n` 表示最多同时运行 `n` 个作业（与 CLI 一样受 `[resource_budget] max_jobs` 封顶）。配额计费跟随该实际启动宽度，而不是估算——见[配额](#quota)。
- `keep_going`（布尔值，可选，默认 `false`）映射为 `--keep-going`（CLI 也接受 `-k`）。默认是历史的中止策略：必需规则失败时，引擎取消运行中的在途作业。设为 `true` 时，已运行的独立规则完成，就绪的独立规则继续派发，失败规则的下游保持阻塞（绝不执行），运行仍以非零退出。仅适用于运行——`dry_run: true` 时忽略（不执行任何操作）。集群（`cluster_id`）运行以相同方式将 flag 带入远程包装器命令。Web **重试**不会重新应用它：运行行不持久化失败策略，重试在默认策略下重新执行。请在新的创建请求中传入 `keep_going`。
- `samples`（字符串数组，可选）映射为 `--samples`（逗号连接）。集群（`cluster_id`）运行以相同方式将其带入远程包装器命令（shell 引用）。
- `targets`（字符串数组，可选）逐项映射为 `-t`。集群（`cluster_id`）运行以相同方式将其带入远程包装器命令（shell 引用）。
- `include_files`（对象，可选）将 **[[include]] 源文件**暂存到工作流旁：键是工作流相对路径（如 `envs/clinical/pixi.toml`），值是文件内容。键按相对工作区路径验证——绝对路径、`..` 组件和退化键（空、仅 `.`、末尾斜杠）被拒绝（`400 INVALID_INCLUDE_PATH`）。键在验证和暂存前规范化，因此 `./workflow.oxoflow` 等别名和重复规范键（包括大小写不敏感别名）被拒绝；任何规范键等于 `workflow.oxoflow`（大小写不敏感）都被拒绝，因为它会覆盖主工作流。文件写入运行目录中 `workflow.oxoflow` 旁，CLI 的 `resolve_includes` 会按原样解析——与本地 `oxo-flow run` 使用相同机制。解析后的工作流还持久保存为运行工作目录中的 `.oxo-flow/resolved-workflow.oxoflow`，`/status`、`/dag-status`、`/instances` 和 `/protected-drift` 加载该快照（见上文解析快照章节），因此状态/DAG 视图看到运行执行的同一合并规则集。除请求体限制外没有单键内容上限（默认 2 MiB，服务器配置中的 `body_limit`）。**工作流锁暂存：** 带 `[engine] locked = true` 的工作流会针对暂存工作流旁的 `oxo-flow.lock` 验证，因此请上传锁文件作为 `include_files` 条目，键为 `oxo-flow.lock`。没有它时运行先被准入，随后以 `LOCK-001` 失败关闭（锁门禁总在启动的 CLI 内运行；Web 层绝不绕过）。没有单独的 `lock_file` 字段。
- `config_overrides`（字符串数组，可选）以 `--arg=KEY=VALUE` 条目将 CLI 配置覆盖传递给启动的运行。每项必须是非空 `KEY=VALUE` 字符串（否则 `400 INVALID_CONFIG_OVERRIDE`）。覆盖值通过共享 `oxo-flow-core::config` 解析器解析，并在 DAG 构建和 `validate_workflow_types` 运行**之前**应用于准入图本身，因此类型化准入检查看到启动的 CLI 执行的同一解析工作流。启动的 CLI 还会强制未知键（它**对未知键发出警告**，不改变任何内容），并**对声明键的无效值硬失败**（例如 `config 'min_quality' expects an integer`）；这些验证失败现在也会在准入时表现为 `400 RUN_ERROR`。覆盖值若包含 shell 元字符（`$`、反引号、`;`、`|`、`&`、`<`、`>`、`\`、`#`，或换行、制表符等控制字符），会在同一共享边界被拒绝为 `400 RUN_ERROR`，且发生在任何运行行写入之前；空格、单引号、普通双引号和其他标点仍有效。接受的值仍按作者形式插值，因此参数边界/通配符展开仍可能变化。因此，覆盖键的拼写错误只会是警告，不会导致运行失败。集群（`cluster_id`）运行将相同覆盖带入远程包装器命令。覆盖和 include 文件键在运行行持久化**之前**验证，因此 `400` 不会留下幽灵 `queued` 运行（`400` 在任何写入之前验证）。
- `allow_protected_drift`（布尔值，可选，默认 `false`）向启动的运行转发 `--allow-protected-drift`：当 [`protected_data_trees`](workflow-format.md) 树下文件相对已记录基线发生变化时，CLI 运行门禁拒绝执行；此 flag 是 Web 上仍然继续的逃生舱（CLI 仍将漂移写入运行日志）。集群（`cluster_id`）运行以相同方式将 flag 带入远程包装器命令。Web **重试**保留门禁——只有原始创建请求可以放宽，与 CLI 自身恢复一致。该 flag 只影响实际运行；`dry_run: true` 时忽略（预览没有可绕过的门禁）。覆盖前先用 `GET /api/runs/{id}/protected-drift` 预览漂移（见下文）。
- `provenance`（布尔值，可选，默认 `false`）向启动的运行转发 `--provenance`：CLI 将每条规则输出的 `sha256` 校验和记录到检查点，以便之后通过 `GET /api/runs/{id}/provenance-verify`（见下文）或 CLI 的 `provenance verify` 审计。仅适用于运行——`dry_run: true` 时忽略（CLI 在此拒绝该 flag）。集群（`cluster_id`）运行以相同方式将 flag 带入远程包装器命令。Web **重试**不会重新应用它（校验和仅由原始创建请求记录）。
- `cluster_id`（可选）指定已配置的 SSH 集群连接：工作目录暂存到该主机并在那里执行（见[集群连接](#cluster-connections-remote-execution)）。

### 列出运行 {#list-runs}

```
GET /api/runs?limit=100&cursor=<created_at>&status=<status>&q=<search>
```

使用游标分页而非页码：将上一页最后一行的 `created_at` 作为 `cursor` 传入（`created_at < cursor`）。`limit` 默认 100，上限 500。响应为 `{ items, next_cursor, total }`，`next_cursor: null` 表示最后一页。每项携带 `dry_run`——见[运行详情](#run-detail)。

### 运行状态 {#run-status}
```
GET /api/runs/{id}/status
```
实时状态：`{ status, phase, nodes: [{ rule, status, started_at, duration_ms, exit_code }], timeline, resources }`。未运行的规则——被 `when` 门禁关闭（`when_verdicts == false`）或因中止取消（`rule_runs` 状态为 `cancelled`，没有记录集合成员关系）——显示为 `skipped`，绝不会成为永远 `pending` 的节点。检查点存在但不可读时返回 `400 INVALID_CHECKPOINT`——见[检查点读取门禁](#checkpoint-read-gates)。

**延续运行与状态来源。** `retry`、`apply-repair` 和 `resume-checkpoint` 启动一个**新**运行行，并在**前驱**工作目录中继续，因此共享检查点。`status` 跟随执行器拥有的运行行：当该行为 `queued`、`running` 或 `paused` 时，即使共享检查点仍保留前驱的失败节点，端点也报告该活跃状态——这关闭了启动后第一次轮询曾出现 `status: failed, phase: executing`、而新 CLI 仍在解析的窗口。`phase` 来自同一行，因此状态和阶段一致。终态（`completed`/`failed`/`cancelled`）是执行器对**本次**运行的结果。`nodes` 表始终反映工作目录的最新检查点：后继运行重写它后，前驱运行的节点表可能显示后继的最终节点状态，而前驱自己的终态 `status` 仍保留历史结果——前驱行绝不重写，其 `failed_rules` 视图同样读取共享检查点。自 issue #1520 OPT-07 起，默认载荷不再在失败节点上携带 `stdout_tail`/`stderr_tail`（对 1000 个失败节点的测量显示，默认约 110 KB，而每个轮询者都带摘录时约 4.3 MB，且没有 SPA 组件在此读取它们）；传入 `?include=tails` 可添加有界摘录，每个节点的完整记录尾部见[逐节点尾部](#per-node-tail)。

`nodes[]` 的时间保证：实际执行的终态节点（`success`、`failed` 或运行级 `cancelled`）根据检查点 `rule_runs` 中的开始/结束时间对报告 `started_at`（RFC 3339 UTC）和 `duration_ms`——完成规则将记录的开始时间与 benchmark wall time 配对；失败和取消规则从时间对计算时长。底层数据确实不存在时，两个字段均为 `null`：`pending`、`running`、`skipped`、合成的“outputs up-to-date”完成（规则未在本次运行执行），以及时间字段引入前引擎写出的检查点。唯一旧版例外是旧检查点中记录了 benchmark 但没有开始时间的 `success` 节点：它保留真实 `duration_ms`，`started_at: null`，而不是捏造开始时间。接管的集群完成（benchmark 的 `recorded_as` 为 `adopted from <backend> job <id>`）是真实测量：它根据 benchmark wall time 报告 `duration_ms`，而 `started_at` 保持 `null`（未记录本地开始时间戳）。

### DAG 状态 {#dag-status}
```
GET /api/runs/{id}/dag-status
```
带逐节点实时状态的 DAG JSON。颜色约定：绿=完成，蓝=运行中，红=失败，灰=跳过或取消。每个节点还遵循与[运行状态](#run-status)相同的 `started_at`/`duration_ms` 时间契约（`started_at` 是 RFC 3339 UTC 时间戳，不是时长的替代）。与 `/status` 一样，默认载荷省略 `stdout_tail`/`stderr_tail`；传入 `?include=tails` 可在失败节点上添加有界摘录（issue #1520 OPT-07）。每个节点的 `environment` 是规则运行所使用的后端类型（`conda`、`mamba`、`pixi`、`docker`、`singularity`、`venv`、`modules` 或 `system`），从运行自己的流水线快照按运行解析方式得出——即 `run`/`dry-run` 使用的同一 `WorkflowConfig::apply_defaults` 调用，将已记录的优先级折叠到每条规则：`env_group` → 规则内联环境 → `[defaults] environment`。因为监控器与执行使用相同折叠逻辑，标签绝不会声称运行未进行的包装。只有不再对应快照规则的节点（工作流编辑后留下的孤立实例）才为 `null`，绝不会捏造 `system`。因**运行**被取消而杀死的规则报告 `status: "cancelled"`——绝非 `failed`——而有自己记录退出码的规则即使运行后来被取消也保持 `failed`。`metrics` 精确划分节点集合：`completed_nodes` 只统计成功规则，`skipped_nodes`（被 `when` 关闭或失败运行中被中止取消的同级规则）加 `cancelled_nodes`（运行级取消）使 `completed + failed + cancelled + running + pending + skipped == total_nodes` 在任何时刻成立。ETA 平均值仅基于成功节点的时长计算——失败、跳过和取消绝不会抬高它。

### 诊断 {#diagnostics}
```
GET /api/runs/{id}/diagnostics
```
确定性错误分析：`{ failed_nodes: [{ rule, error_pattern, likely_cause, suggestions, auto_fixable, fix_action, relevant_log_lines }], warnings, resource_bottlenecks }`。使用 31 种确定性错误模式——本端点零 AI。诊断只读取 `execution.log` 最新 256 KiB（基于 seek 的尾部，丢弃不完整首行），绝不读取整个文件。运行报告和 AI explain 路径（`POST /api/ai/explain`）共享完全相同的 `DIAGNOSTICS_LOG_TAIL_BYTES` 窗口——三个界面不会分叉。

### 运行详情 {#run-detail}
```
GET /api/runs/{id}
```
完整运行行：`{ id, user_id, pipeline_id, workflow_name, pipeline_snapshot, duration_secs, status, phase, dry_run, workdir, artifacts_incomplete, cluster_id, started_at, finished_at, created_at }`——其他运行端点以其身份为键。`workflow_name` 和 `duration_secs` 与列表项携带的值相同（`duration_secs` 是 `started_at` 到 `finished_at` 的耗时，运行结束前为 `null`）。（旧行的 `pipeline_id`/`pipeline_snapshot` 可能为 `null`；没有 `pid`——主机进程 id 仍为引擎内部信息。）`dry_run` 反映创建请求（`dry_run: true` 启动的预览运行为 `true`），并同时出现在列表和详情响应中——该列引入前创建的旧行读取为 `false`。

`artifacts_incomplete`（也出现在列表项中）仅在集群运行的结果拉取失败时非 `null`：远程执行已完成，但输出无法传回，因此本地工作目录——运行日志、预览和报告的数据源——缺失或陈旧。它携带拉取错误文本（包括远程退出码；对于绝对路径/`..` 符号链接输出等被拒绝成员，还包括问题成员、目标、策略和补救措施）。此类运行**绝不会**报告为 `completed`：它通过与非零远程退出相同的非成功路径标记为失败，因此 `status` 为 `failed`、`phase` 为 `failed`，原因同时记录到日志并持久化于此，供 UI 使用。

`cluster_id`（也出现在列表项中）记录运行被路由到的集群，在派发时持久化。本地运行以及没有 Web 集群领域路由事实的运行为 `null`——重试在本地重新执行，恢复行也携带 `null`，即使启动的 CLI `resume` 可能通过检查点记录的集群 profile 重新连接。它是取消的持久事实来源（见下文取消）：能在服务器重启后存活，而内存路由注册表不能。

### 运行预览 {#run-preview}
```
GET /api/runs/{id}/preview
```
实例级 dry-run 计划（`checkpoint_preview` + 执行顺序），dry-run 完成时由执行器持久化为 `dry-run-preview.json`。预览在已完成的 dry-run 终态提交**之前**原子写入，因此观察到该运行为终态的客户端可以立即读取预览（反向顺序曾在负载下竞态：已完成的 dry-run 短暂返回 `404 NO_PREVIEW`）。保证覆盖通过正常完成路径终结的 dry-run：在终结前被取消或失败的运行绝不生成预览；16 MiB 日志头窗口之外或位于不可读日志头之后的预览无法提取；日志头读取超时或预览写入失败/超时（各记录为警告）会使运行没有预览。从未生成预览、预览写入失败或工作目录路径不是常规文件时返回 `404 NO_PREVIEW`（规则可写的工作目录可能包含特殊文件）。服务器写入的大于 16 MiB 的预览文件返回 `413 PREVIEW_TOO_LARGE`，无法解析的预览文档返回 `500 PREVIEW_PARSE_ERROR`。

### 受保护树漂移预览 {#protected-tree-drift-preview}
```
GET /api/runs/{id}/protected-drift
```
对运行的 `[engine] protected_data_trees` 进行只读漂移审计。响应镜像 CLI dry-run 的 `protected_tree_drift` 对象：

```json
{
  "drifted_files": ["raw/S1.fq: 1024 B @<baseline-time> → 0 B @<current-time> (TRUNCATED)"],
  "new_trees": 0,
  "warnings": []
}
```

- `drifted_files`——每个漂移文件一行人类可读说明（移除/新增/变更，带 `(TRUNCATED)` 和 `sha256:` 标签——与 CLI dry-run 和运行门禁拒绝使用相同的 `ManifestChange::describe` 渲染）。
- `new_trees`——`[engine] protected_data_trees` 中已存在但尚无基线的树。下一次真正的 `oxo-flow run` 会采纳它们；本预览绝不会。
- `warnings`——未阻止审计的逐树问题（不可读树、忽略空路径值、被跳过的无效或越界 `protected_data_trees` 条目与检查点基线键——绝对路径或含 `..` 的条目、经符号链接解析到工作目录之外的树，或来自旧检查点的基线键；被跳过的键本身绝不会回显，因此宿主路径不会经由警告行泄漏）。

预览**只读**：不同于 `oxo-flow run` 会将新基线持久化到检查点，此处不记录任何内容——重复调用结果稳定，绝不创建或修改检查点文件。干净但尚未建立基线的运行报告空 `drifted_files` 和非零 `new_trees`。审计读取树**当前**状态：文件仍可能在此调用与下次运行之间变化，创建运行上的 `allow_protected_drift` 覆盖的正是这个窗口。声明的树来自运行执行的工作流（持久化的解析快照/运行工作目录源文件；单文档运行回退到宿主文档）。它**失败关闭**：无法加载任何工作流源时，端点返回 `500 {"code": "WORKFLOW_UNREADABLE", …}`，而不是报告干净的空结果——“无法读取声明”绝不呈现为“没有漂移”。未知或非当前用户运行返回 `404`；后端不提供运行服务时返回 `503`。

### Provenance 验证 {#provenance-verify}
```
GET /api/runs/{id}/provenance-verify
```
审计运行记录到检查点的输出文件校验和（CLI→Web 对等，`oxo-flow --json provenance verify <checkpoint>`）。端点针对运行的 `workdir/.oxo-flow/checkpoint.json` 调用 CLI 二进制，并转发判定：

```json
{
  "checkpoint": "/abs/workdir/.oxo-flow/checkpoint.json",
  "matched": 1,
  "mismatched": 0,
  "missing": 1,
  "cleaned": 0,
  "ok": false,
  "entries": [
    {"file": "gone.txt", "status": "missing"},
    {"file": "out.txt", "status": "matched", "expected": "sha256:…", "actual": "sha256:…"}
  ],
  "workflow_content_check": {"status": "matched", "recorded": "sha256:…", "actual": "sha256:…"}
}
```

- `entries`——每个被审计文件一项，扁平结构（CLI 在 `--json` 文档中嵌套于 `verify` 下）；`status` 为 `matched`、`mismatched`、`missing`（输出消失）或 `cleaned`（运行结束门禁清扫的临时输出）。校验和使用 CLI 的 `sha256:<hex>` 形式。
- `workflow_content_check`——CLI 对工作流文件重新哈希的判定：`matched`（记录路径上的工作流仍哈希为记录摘要）、`changed`（运行后字节发生变化——与输出漂移一样导致 `ok: false` 的漂移发现）或 `unverifiable`（记录路径缺失/不可读——报告但不失败）。检查点没有内容摘要时为 `null`（旧版检查点）。
- `ok`——仅当 `mismatched == 0 && missing == 0` 且工作流内容检查不是 `changed` 时为 `true`（镜像 CLI 退出码 1 = 漂移的策略；此处漂移是 200 发现，不是 HTTP 错误）。
- `note`——仅当检查点没有已存校验和时出现（运行创建时未设 `provenance: true`）：CLI 提示使用 `--provenance` 重跑，并带 `matched: 0` 和空 `entries`（`ok: true`）。

校验和跟踪为可选：创建运行时传入 `"provenance": true`（转发为 CLI 的 `--provenance`），运行会将输出 `sha256` 校验和记录到检查点。端点**只读**——验证绝不修改检查点。检查点位于运行自己的工作目录（`runs/<run_id>/.oxo-flow/checkpoint.json`），后续运行不会写入，因此运行记录的校验和在工作目录树存续期间始终可审计；按设计只有 `retry` 和 `resume-checkpoint` 在该目录中继续。错误：`404 NOT_FOUND`（未知/非当前用户运行）、`404 NO_WORKDIR`（运行无工作目录）、`404 NO_CHECKPOINT`（工作目录下无检查点）、`400 INVALID_CHECKPOINT`（CLI 判定检查点格式错误）、`500 PROVENANCE_VERIFY_ERROR`（CLI 输出无法解析——通常是旧二进制；请设置 `OXO_FLOW_BIN` 指向当前版本）、后端不提供运行服务时 `503`。

### AI 状态 {#ai-status}
```
GET /api/runs/{id}/ai-status
```
从运行检查点提取的节点级执行状态——AI 端点（explain/interpret）消费的输入。响应是 `MonitorStatus`（`{ overall, alerts, resource_forecast, estimated_completion }`）加上采样指标的原始 `timeline`。
监控 `status` 对象带有遗留英文 `estimated_completion` 字符串，以及用于本地化渲染的增量结构化字段 `eta_state`（`"estimating"` | `"complete"`，未知时省略）和 `eta_seconds`（预计剩余秒数，仅在估算时非空）。两个结构化字段在未知时以及旧服务器上都会省略（此时监控页回退到 `estimated_completion`）。

内存数值来自运行的进程树采样器（`metrics.jsonl`，每 5 秒刷新）：在 Linux 上每个进程贡献其比例集大小（PSS，取自 `/proc/<pid>/smaps_rollup`），因此共享库与解释器页不会在进程树内被重复计算；PSS 不可读时回退到 RSS；其他平台汇总 RSS。百分比针对 **cgroup 感知的内存上限**（`detect_system_limits().memory_mb`，否则主机物理总量）计算，并钳制在 `0..=100`（issue #1721）——超过上限的测量报告 `100.0%`，绝不会出现 `774.9%` 这样虚高的数字；非有限值或非正上限报告 `0%`：

- `resource_forecast.oom_risk` = `clamp(memory_pct / 100, 0..=1)`。
- `resource_forecast.memory_trend`：高于 80% 时为 `"rising (X%)"`，否则为 `"stable"`（X 为钳制后的百分比）。
- 内存告警（`alert_id: "resource:memory"`）在高于 80%（`warn`）、高于 90%（`alert`）、高于 95%（`critical`）时触发；其 `prediction` 同时说明测量值与上限——`"Run memory at 100.0% of the 24576 MB memory limit (1000000 MB used by the run's process tree) -- risk of OOM"`——critical 级建议为 `"Reduce parallel jobs or raise the memory limit; the run is not paused automatically."`。该告警仅作提示：`auto_fixable: false`、`needs_approval: false`——监控器中没有任何东西会暂停或终止运行。

### 运行报告 {#run-report}
```
GET /api/runs/{id}/report
```
报告页面渲染的确定性报告对象：运行身份、带时间的节点状态、输出文件树。零 AI——同一对象也用于回答 `report/ask` 并为 `report/visualize` 提供数据。`file_tree[].path` 相对于运行工作目录、使用正斜杠（与 `/results` 同源的列表：`name` 是基名，该路径可直接用于 `GET /api/runs/{id}/files?path=`，绝不返回绝对宿主机路径；引擎的 `execution.log` / `workflow.oxoflow` 簿记文件不会进入文件树）。与诊断端点一样，报告只汇总 `execution.log` 最新 256 KiB；完整日志仍在 `GET /api/runs/{id}/logs`。报告**能感知失败**：失败运行的叙述标题指出失败规则和退出码，并携带来自检查点结构化失败数据的 `run_status` + `failed_rules: [{rule, exit_code, stderr_tail, stdout_tail}]`。`key_findings` 根据诊断引擎的结构化模式 id 分类——OOM 发现要求引擎的 `oom_killed` 模式，该模式在退出码 137/SIGKILL 或 OOM-killer 日志模式与 OOM 退出码（137/9）**同时**匹配时发出；仅记录“out of memory”后以退出码 3 结束的规则不会分类为 OOM。规则名称和自由文本绝不进行子串匹配，因此名为 `boom` 但退出码为 3 的规则不会被当作内存问题。`qc_summary.total_files` 统计**文件**（目录单独在 `qc_summary.directories` 报告），与报告页面渲染的“Output Files”统计一致。检查点无法读取时报告仍不会失败：它记录警告并提供空失败数据（`failed_rules: []`）——见[检查点读取门禁](#checkpoint-read-gates)。

规范化资源/成本账本（`oxo-flow.resource-ledger/v1`）是 **CLI 界面**：`oxo-flow report --run <DIR> --resource-ledger -f json|csv`（与 `--acct <sacct.csv>` 对账仅支持 JSON——CSV + `--acct` 作为用法错误失败关闭，因为 CSV 无法携带调度器总计、对账或冲突）。本端点返回 SPA 的报告对象，不流式传输账本文档；没有账本路由。schema 和“未知不等于零”语义见 [`report`](../commands/report.md#resource-ledger-resource-ledger)，逐调度器覆盖矩阵见 [`run-on-cluster`](../how-to/run-on-cluster.md#resource-ledger-and-scheduler-limits)。

### 报告问答 {#report-qa}
```
POST /api/runs/{id}/report/ask
Content-Type: application/json

{"question": "which rules failed and why"}
```
从确定性报告回答（对失败节点、时长、文件树进行模式匹配）——不是 LLM 调用。返回答案字符串。失败运行时，**每个**问题都从失败数据回答（规则、退出码、有界 stderr 摘录——stderr 为空时回退到 stdout 尾部）——绝不会声称运行成功。

### 运行状态退出码与失败尾部 {#run-status-exit-codes-and-failure-tails}

`GET /api/runs/{id}/status`、`/dag-status` 和 `/instances` 从检查点的 `rule_runs` 记录填充 `exit_code` 和终态时间字段：记录带退出码的规则（完成规则的 `0` 或失败时记录的退出码）会报告它。自 issue #1520 OPT-07 起，逐节点 `stderr_tail`/`stdout_tail` 默认**省略**于这些轮询响应之外——没有 SPA 组件在此读取它们，且携带它们会成倍增加每个轮询者的载荷（测量：合成的 1000 失败节点检查点默认序列化约 110 KB，带摘录约 4.3 MB）。外部使用方可通过 `?include=tails` 按请求选择重新加入有界摘录；每个节点的完整记录证据由[逐节点尾部](#per-node-tail)提供。无法识别的 `include` token（例如拼错的 `include=tail`）被静默忽略——按设计向前兼容，因此使用方不会意外扩大响应；扩大但错误的载荷始终是已记录的默认值。自 issue #1520 OPT-02 起，检查点尾部为有界**摘录**——每个流最多 2 KiB，前 1 KiB + 后 1 KiB（`OXO_FLOW_TAIL_EXCERPT_BYTES`）——而完整有界尾部（`OXO_FLOW_OUTPUT_TAIL_BYTES`，默认 64 KiB）保存在 `<workdir>/.oxo-flow/rule-logs/` 下的逐运行 sidecar 中，轮询状态端点有意**绝不打开**它（诊断读取不应在热路径上变成每次请求的文件 I/O）；逐节点尾部端点、CLI `report` 和 AI 解释通过 stat-first 门禁读取 sidecar，并将缺失/截断/超大 sidecar 报告为未知，绝不呈现为空成功。记录中仍带完整内联尾部且无 sidecar 引用的旧检查点按原样可读。引擎在**没有**会计记录时结算的规则——合成的已是最新行、升级前检查点或后端无法结算的集群会计——报告 `exit_code: null`：未知绝不会渲染为捏造的 `0`，监控器显示 `-`。AI 监控器（`/ai-status`）在**内部**接收相同尾部——响应边界只在 `/status`、`/dag-status` 和 `/instances` 剥离它们——并在回退到仅退出码特征之前，通过共享 `DiagnosticsEngine` 模式表分类失败；其告警携带稳定的 `alert_id` 以便跨轮询去重。AI 聊天的 `get_run_status` 工具同样仍携带摘录（它正是用这些数据回答“我的规则为什么失败？”）。

### 检查点读取门禁 {#checkpoint-read-gates}

每个运行监控端点都通过引擎的 stat-first、大小上限读取器加载运行检查点（上限 `OXO_FLOW_CHECKPOINT_MAX_BYTES`，默认 64 MiB）。检查点**不存在**表示运行从未开始，保留历史契约：`/status`、`/dag-status` 和其他读取端点返回正常的空 200。检查点**存在但不可信**时绝不打开或缓冲：非常规文件（预置 FIFO、socket 或设备——对无写入者的 FIFO 调用 `open` 会永远阻塞轮询端点）、超过读取上限的文件和损坏 JSON 都返回 `400 INVALID_CHECKPOINT`，消息为 `run checkpoint could not be read: …`（结构化 `{code, message, detail, suggestion}` 格式）。该映射适用于 `GET /api/runs/{id}/status`、`/dag-status`、`/diagnostics`、`/instances`、`/ai-status`、`POST /api/runs/{id}/report/visualize`、`POST /api/runs/{id}/retry` 和 `POST /api/ai/explain`；AI 聊天的 `get_run_status` 工具以相同条件抛出工具错误。有两个使用方有意降级而非失败：运行报告（不可读检查点记录警告并报告为空失败数据——报告保持不会失败）和终态 webhook 投递（best-effort；规则计数回退为零）。监控端点背后的解析工作流快照读取（`<workdir>/.oxo-flow/resolved-workflow.oxoflow`）使用相同门禁（常规文件、16 MiB 上限），但**静默**回退：非常规或超大的快照使端点使用运行行的宿主快照——暂存 include 运行的已记录来源——而不是报错。

### 轮询路径缓存 {#poll-path-caching}

轮询监控端点（`/status`、`/dag-status`、`/instances`、`/ai-status`）以每个文件的 stat 身份（Unix 上为 `dev + ino + size + mtime_ns`）为键，缓存解析后的检查点、派生的节点向量、解析后的工作流/DAG 状态和指标窗口，因此未变化的检查点从内存回答，无需每次请求重新解析（issue #1520 OPT-06）。使用方可依赖的语义：

- **新鲜度：** 引擎通过暂存原子写协议（临时文件 + rename）写入每个检查点，因此重写会产生新 inode 和新键——写入后的轮询立即反映新内容，绝不会得到陈旧缓存。缓存另有 1 秒 TTL 作为粗时间戳文件系统（NFS）的后备，因为同大小重写可能沿用旧键；本地文件系统上纳秒身份会先失效。
- **字节一致性：** 检查点未变化时，检查点派生的 `nodes` 载荷在轮询间字节一致；`timeline` 和 `resources` 是实时字段，不在保证范围内。
- **失败绝不缓存：** FIFO/socket/设备或超大检查点每次轮询都返回 `400 INVALID_CHECKPOINT`（上述读取门禁始终位于缓存上游），缺失检查点每次轮询保持空 200 契约。
- **上限：** 每种缓存最多 8 项（解析检查点、节点向量、合并向量、工作流/DAG 状态、指标窗口），按最近最少使用淘汰；条目仅存在于服务器进程内并随进程消亡，因此不同运行绝不共享缓存状态。

取消/重试/恢复不受影响：它们通过相同的 stat 键读取器重新读取，且刚写出的检查点具有新身份。

### 报告可视化 {#report-visualization}
```
POST /api/runs/{id}/report/visualize
Content-Type: application/json

{"type": "files" | "durations" | "volcano"}
```
图表数据来自真实来源：`files` 映射运行文件树（`{name, size_bytes}`），其他类型映射检查点中的逐规则时长——没有预置行。接受类型为 `files`、`durations`、`volcano`、`heatmap`、`coverage`、`pathway`、`bar` 和 `line`；类型选择数据集并在 `chart_type` 中回显。其他值返回 `400 INVALID_CHART_TYPE` 和支持列表——绝不会回显到 200 spec 中。

### 智能重试 {#smart-retry}
```
POST /api/runs/{id}/retry
Content-Type: application/json

{"skip_succeeded": true}
```
重试会启动真实运行，因此消耗相同的每分钟运行限流器和相同的原子配额准入——超预算的重试返回 `429 RUN_RATE_LIMITED` / `QUOTA_EXCEEDED`（重试启动时不带 `-j`，因此其配额计费为宽度 1 的需求——最大的单条规则；见[配额](#quota)）。它在**前驱运行的工作目录**中执行（与 `resume-checkpoint` 一样）：重试是同一运行谱系的显式延续，而不是新的运行历史条目，因此它是按设计唯一写入现有运行目录树的路径。新的 `POST /api/runs` 绝不如此——它总是获得自己的工作目录。端点**不接受修复载荷**：监控器显示的诊断 `fix_action` 仅供参考（占位值，没有任何东西应用它），因此 Web UI 将其操作标记为“Retry unchanged”，而不是声称已应用修复。见[诊断引擎 → Web 监控器失败面板操作](diagnostics-engine.md#failure-panel-actions-in-the-web-monitor)。与所有 `ApiResult` 错误一样，429 不带 `Retry-After` 头（类型化元组无法携带头）——倒计时在错误 `message` 中（`retry in {wait_secs}s`）。

`skip_succeeded`（默认 `true`）选择哪些规则重新执行。返回的计划和启动的 CLI flags 来自同一决策（`retry_spawn_flags`）：flags 决定 CLI 可以复用哪些检查点记录。计划是**验证前**的，仅供参考——重试启动还携带 `--verify-outputs`，因此严格清单验证只能**扩大**执行集合（列在 `will_skip` 中但输出验证失败的规则会与其已完成下游一起重新执行）；绝不会跳过输出验证失败的规则。`will_rerun` 同样是估算：它加入失败/取消规则及其直接下游，而引擎的运行时失效可能传递级联：

- `skip_succeeded: true`——重试以 `--resume-failed` 启动（不带 `--rerun`）。失败和取消规则重新执行，检查点的级联失效重跑其下游，闭包之外的完成规则保留检查点记录并列在 `will_skip` 中（仅供参考——严格验证仍可能重跑其中一个）。`will_rerun` 列出预期重新执行的集合。
- `skip_succeeded: false`——重试以 `--rerun` 启动，无视检查点状态重新执行**每条**规则。`will_rerun` 列出工作流全部规则（DAG 顺序），`will_skip` 为空——与实际执行集合相同。

`from_rule`：设置为规则名（例如 `"b"`）时，重试从该规则**向下游**重跑——引擎计算 DAG 中指定规则的传递依赖闭包，并在新鲜度门禁运行前使其检查点条目失效，因此下游规则使用新的上游输出重新执行，而不是带着陈旧产物静默通过新鲜度门禁。启动的 CLI 直接接收 `--from-rule <name>`（与 CLI 自己的 `--from-rule` flag 使用相同闭包计算——一个引擎，两个界面）。指定规则上游目标集合中的失败和取消规则没有成功检查点记录，因此也会重新执行；计划将它们与下游闭包一起列入 `will_rerun`。对于重新执行集合，`--from-rule` 包含 `skip_succeeded`：该集合之外的完成规则保留检查点状态，因此无论 `skip_succeeded` 如何，计划都将它们列入 `will_skip`（仅供参考：严格验证仍可能重跑其中一条及其已完成下游）。`from_rule` 指定的规则不在 DAG 中时，在插入任何运行行或启动 CLI **之前**拒绝：`400 {"code": "RULE_NOT_FOUND", "message": "from_rule '<name>' is not a rule in the workflow this run executed — nothing was spawned"}`。匹配是精确的——不展开前缀。

启动的 CLI 还携带 `--verify-outputs`：重试是前驱运行的延续，因此计划复用的每条完成规则都必须通过记录的输出清单检查（大小 + 有上限的 `sha256`），而不是历史上的大小+mtime 门禁。输出缺失、大小变化、内容变化或无哈希的规则——及其已完成下游——会在运行报告已是最新之前重新执行。上述三种重试形式都会发送该 flag；使用 `--rerun` 时所有规则都执行，因此检查为 no-op。本地 Web 启动环境允许列表还转发 `OXO_FLOW_MANIFEST_HASH_MAX_BYTES`，因此重试按操作者的上限哈希，而不是 64 MiB 默认值。普通创建不受影响：它是新的 `run`，按设计保留历史门禁。

重试**确实执行**：返回的 `new_run_id` 是数据库中的真实运行（相同工作目录、相同所有者），以上述 flag 对启动，使 `will_rerun` 列出的规则无视现有输出重新执行，检查点级联失效重跑其下游。重试**重放原运行的 `config_overrides`**：新行携带已存覆盖，启动的 CLI 接收相同的 `--arg=KEY=VALUE` 条目，因此重试按其声称重做的配置执行，而不是静默回退默认值。返回 `{ new_run_id, will_rerun: [...], will_skip: [...] }`——之前在失败运行上计划为空时（例如在生成时因配置错误、尚未执行任何规则而死亡），还附带可选 `note`；除非修复错误，否则重试会以相同方式再次失败。设置 `from_rule` 时，计划的 `will_rerun` 列表包含指定规则、每个传递依赖（下游闭包）以及其上游目标集合中的任何失败/取消规则（它们也重新执行，因为没有成功检查点记录），`will_skip` 包含剩余完成规则——这是验证前的复用估算；严格清单验证仍可能重跑其中一条（及其已完成下游）。

### 应用已审查修复 {#apply-reviewed-repair}
```
POST /api/runs/{id}/apply-repair
Content-Type: application/json

{"patch": "<complete repaired .oxoflow workflow TOML>"}
```
将**已审查**修复补丁应用于终态 FAILED 运行的工作流。`patch` 是完整 `.oxoflow` 工作流文档——与 CLI 验证修复路径写入的形状完全相同（`run --apply-patch`，见[已审查补丁修复](../commands/run.md#reviewed-patch-repair-apply-patch)）；没有 diff 语法。Web 层通过共享核心解析器验证补丁可解析为工作流（否则 `400 INVALID_PATCH`），但**绝不自行写入工作流**：补丁暂存到运行工作目录的 `.oxo-flow/reviewed-repair-<run_id>.oxoflow`，启动的 CLI apply 路径（形状验证 → 归档 → 原子写入）是唯一的工作流修改者，因此会删除规则或章节的补丁会被与 CLI 界面相同的门禁拒绝——绝不会盲目写入。

端点调用**与扩展命令和跨界面对等测试框架相同的 CLI 调用**（`tests/remediation_continuity.rs`）——`run <workflow> --workdir <workdir> --apply-patch <patch>`，通过 Web 执行器的启动机制执行（与其他 Web 启动运行相同的环境允许列表、退出码包装器和日志捕获）。只有规则在重新尝试期间失败时补丁才应用；随后进行一次有界的 `--resume-failed` 重跑以验证。原运行的 `config_overrides` 会重放，使重新尝试推导相同配置（相同规则指纹），与重试一致。

请求是**真实**运行，消耗与创建/重试相同的预算：运行限流器、持久配额准入（宽度 1，与重试相同——验证重跑启动时不带 `-j`；见[配额](#quota)），以及原子工作目录/流水线认领（同一工作目录上第二个活跃运行返回 `409 RUN_NOT_TERMINAL`）。它延续前驱运行的工作目录——这是允许这样做的第三条也是最后一条路径，与重试和恢复检查点并列——因为 CLI apply 路径的验证重跑由检查点驱动。审计中间件以 **required** 持久性记录变更（与重试/取消同类）。

返回：

```json
{
  "run_id": "<new run id>",
  "repair_source_run": "<the failed run>",
  "patch_path": "<workdir>/.oxo-flow/reviewed-repair-<run_id>.oxoflow",
  "note": "Run <new run id> re-attempts the failed workflow with the reviewed patch..."
}
```

`REPAIR_APPLIED` / `REPAIR_RERUN_*` 结果在启动的运行**期间**产生（验证重跑执行真实规则），因此本端点返回新运行句柄；运行进入终态后通过下面的 GET 读取记录。错误：`404 NOT_FOUND`（未知/非当前用户运行）、`409 RUN_NOT_TERMINAL`（运行仍活跃，或其工作目录/流水线上有另一活跃运行）、`409 RUN_NOT_FAILED`（完成/取消的运行没有可修复内容——补丁只应用于失败的重新尝试；确实需要修复时先重试运行）、`404 NO_WORKDIR`（旧行无工作目录）、`404 NO_CHECKPOINT`（工作目录下无检查点）、`400 INVALID_PATCH`（补丁不是可解析工作流文档）、后端不提供运行服务时 `503`。

### 修复记录 {#repair-record}
```
GET /api/runs/{id}/repair
```
读取检查点的 `repair_record`——与 CLI 叙述并持久化的 `REPAIR_APPLIED` / `REPAIR_RERUN_*` 契约相同，通过引擎自己的检查点加载器原样提供：

```json
{
  "run_id": "<id>",
  "checkpoint_present": true,
  "repair_record": {
    "applied": true,
    "session_id": "reviewed-patch",
    "rerun_attempted": true,
    "rerun_succeeded": true,
    "detail": "verification rerun completed the workflow",
    "timestamp": "<rfc3339>"
  }
}
```

从未应用修复时 `repair_record` 为 `null`（旧检查点以 `None` 加载）；`checkpoint_present: false` 用于区分“没有检查点可读”和“尚未修复”。只读端点适用于所有界面的修复——CLI 应用的 `--apply-patch` 或 AI 恢复修复都写入同一字段，因此 Web 客户端可以验证和审计在任何地方发生的修复。错误：`404 NOT_FOUND`（未知/非当前用户运行）、后端不提供运行服务时 `503`。

### 取消 {#cancel}
```
POST /api/runs/{id}/cancel
```
取消运行中/等待中的运行。响应为 `{run_id, status, cancelled_at, unresolved_jobs}`。

**远程**运行根据持久化 `runs.cluster_id` 列中记录的集群取消，因此取消能在服务器重启后存活——内存路由注册表只作为快速路径查阅，而不是事实来源。由于被路由的作业可能比启动它的包装器活得更久，端点不再把 best-effort 信号当作无条件成功：取消路径已发送信号但无法**确认**其死亡的每个作业都出现在 `unresolved_jobs` 中，这是一个 `{run_id, cluster_id, reason}` 数组（所有目标确认消失时为空）。这涵盖在 `SIGTERM`/`SIGKILL` 后仍存活的远程进程、运行期间配置被删除的集群、解析集群时的数据库错误，以及本地运行无法读取持久化 PID（存储错误）：该本地目标以 `cluster_id: ""` 和原因 `process id lookup failed; the local process could not be signalled` 列出，绝不会是干净的 `[]`。非空 `unresolved_jobs` 应视为“已尝试杀死但未验证”，并继续跟进指定作业。若取消自己在终态写入 compare-and-set 中输给竞争的终结者，处理器会重读获胜行（`409 RUN_NOT_ACTIVE` 并给出其真实状态，行已消失时为 `404 NOT_FOUND`）；该重读的存储错误返回 `500 DB_ERROR`——绝不虚构状态。

### 暂停/恢复 {#pause-resume}
```
POST /api/runs/{id}/pause
POST /api/runs/{id}/resume
```
暂停运行中的运行（`{"reason": "..."}` 可选；其他请求体字段被忽略）并恢复它。**恢复**时，`from_rule` 字段会被拒绝，返回 `400 UNSUPPORTED_FIELD`——暂停的运行原地继续，因此从特定规则重跑没有意义（见上文智能重试：应取消运行后重试）。对终态运行执行**暂停**返回 `409 RUN_NOT_ACTIVE`；对任何非 `paused` 状态（包括终态）运行执行**恢复**返回 `409 RUN_NOT_PAUSED`。

两个端点都向运行的活跃进程组发送信号，因此没有注册进程组的行会被拒绝并返回 `409`，而不会在数据库中翻转状态：**暂停**返回 `409 NO_PROCESS_GROUP`（排队运行没有可冻结的进程），**恢复**返回 `409 RUN_NOT_RESUMABLE`（进程已退出的暂停运行没有可解冻的进程——写入 `running` 会显示它正在执行但背后空无一物）。两种情况下已存状态均保持不变。

状态翻转本身是 compare-and-set：**暂停**只将仍为 `running` 的行移走，**恢复**只将仍为 `paused` 的行移走。如果行在处理器读取与受保护写入之间离开该状态，转换输掉竞态，端点返回 `409 RUN_STATE_CHANGED` 且不重写该行。失败的请求会重新读取该行，并按所见状态协调进程组，使行与进程不会分歧。只有当运行不再为 `paused` 时才解冻进程组（`SIGCONT`）——即它已进入终态；如果观察到 `paused`，冻结来自并发的**同目标暂停**且对方获胜，失败方保持冻结。只有当运行不再为 `running` 时才重新冻结进程组（`SIGSTOP`）——即它已进入终态；如果观察到 `running`，解冻来自并发的**同目标恢复**且对方获胜，失败方保持运行。因此两个处理器在并发同目标请求下幂等，绝不会留下进程被冻结的终态行（或进程仍在运行的暂停行）。若输掉 compare-and-set 后的重读失败（存储错误），端点返回 `500 DB_ERROR` 并让进程组保持当前状态——它不猜测获胜状态，也不发送 `SIGCONT`/`SIGSTOP`；若获胜状态是行已缺失，则端点返回 `409 RUN_STATE_CHANGED`（`row no longer exists`）。

### 日志 {#logs}
```
GET /api/runs/{id}/logs
```
返回执行日志文本——最多保留最新 8 MiB；日志更大时带明确的 `[log truncated …]` 标记行（每次请求缓冲数 GB 日志会成为内存放大面）。出现标记时请从运行工作目录读取完整文件。

### 逐节点尾部 {#per-node-tail}
```
GET /api/runs/{id}/nodes/{rule}/tail
GET /api/runs/{id}/nodes/{rule}/tail?stream=stdout
```
**一条**规则实例的完整记录 stdout/stderr 尾部（issue #1520 OPT-07）——这是轮询状态/DAG/实例响应默认省略的证据的读取界面。`{rule}` 是检查点中的展开实例名（`align_S1`）；`stream` 为 `stderr`（默认）或 `stdout`，其他值返回 `400 INVALID_TAIL_STREAM`。响应为 `{rule, stream, source, tail, note?}`：

- `source: "sidecar"`——通过 OPT-02 门禁读取器（stat-first 常规文件检查加精确记录长度匹配）从 `<workdir>/.oxo-flow/rule-logs/` 下逐规则 sidecar 读取的完整有界尾部。这是精确记录的尾部，最多 `OXO_FLOW_OUTPUT_TAIL_BYTES`（默认 64 KiB）。
- `source: "inline"`——记录中的内联文本**就是**完整记录尾部：OPT-02 之前的旧检查点、能容纳在 2 KiB 摘录内的输出，或记录时 sidecar 写入降级。
- `source: "excerpt"`——引用的 sidecar **无法可信**（缺失、非常规、截断、超大、不可读）：以内联摘录作为当前最佳证据提供，`note` 说明发生了什么。未知绝不会渲染为空成功——使用方始终能区分“工具没有输出”和“尾部不可用”。
- `source: "not_recorded"`——此流没有捕获任何内容；`tail` 省略而不是空字符串。

错误：`404 NODE_NOT_FOUND`（检查点中没有该规则/实例的执行记录）、`404 NO_WORKDIR`、`404 NO_CHECKPOINT`、`400 INVALID_CHECKPOINT`（见[检查点读取门禁](#checkpoint-read-gates)）、`400 INVALID_TAIL_STREAM`，未知或非当前用户运行返回 `404`。

### 结果 {#results}
```
GET /api/runs/{id}/results
```
返回带大小和类型的输出文件树。每个条目携带 `name`（基名）、`path`、`size_bytes` 与 `is_dir`；`path` 相对于运行工作目录、使用正斜杠（例如 `results/sample1/peaks.bed`），可直接传给 `GET /api/runs/{id}/files?path=`。绝不返回绝对宿主机路径。

### 文件——下载/预览/zip {#files-download-preview-zip}
```
GET /api/runs/{id}/files?path=<relative-path>
GET /api/runs/{id}/files?path=<relative-path>&preview=true
```
只读结果交付层：

- **文件** → 字节带 `ETag`、`Content-Disposition: attachment`，支持单范围请求（`Range: bytes=a-b` → 206；格式错误/多范围请求按 RFC 9110 降级为完整响应体）
- **目录** → 流式 STORE 模式 zip（无临时归档）
- `preview=true` → 对文本类格式返回截断 JSON（上限 100 KB）或内联图像字节；其他类型返回 `415 NO_PREVIEW`
- 路径被限制在运行工作目录内（拒绝目录穿越）；敏感文件名（.env、密钥、凭据）绝不提供
- 引擎内部 `.oxo-flow/` 状态（检查点、解析快照、逐规则日志 sidecar、修复补丁）绝不提供：请求路径的第一个分量是 `.oxo-flow`（规范化 `.` 与重复斜杠之后——包括 `./.oxo-flow/...`）时返回 `400 INVALID_PATH`；目录 zip 在任意深度跳过 `.oxo-flow` 子树。位于 `.oxo-flow` 之外、名字为 `checkpoint.json` 的用户输出仍会正常提供
- 绝不跟随符号链接：请求路径本身或经过符号链接（末端或中间、树内或越界）时返回 `415 NOT_REGULAR_FILE`，结构化消息说明策略和修复方式（写入常规文件/复制或 reflink 目标）；目录 zip 下载跳过符号链接条目。远程结果拉取解压只接受相对、树内且不含 `..` 的符号链接目标；绝对或含 `..` 的链接目标会使整个拉取失败。见[符号链接输出策略](../how-to/run-on-cluster.md#symlink-outputs-policy)
- 浏览器下载使用 SPA 的认证 `fetch` 路径（`Authorization: Bearer` 头 → Blob → object URL）；令牌不放在下载 URL 查询字符串中，未认证的 `401` 会将 SPA 重定向到登录页，而不是保存空文件

### 实例 {#instances}
```
GET /api/runs/{id}/instances
```
sample×rule 实例表：检查点已知的每个展开实例（`qc_auto-discovered_S1` → 规则 `qc`、组 `auto-discovered`、样本 `S1`），带状态、时长和退出码——回答“哪个样本在哪条规则下失败”。与 `/status` 一样，默认行省略 `stderr_tail`/`stdout_tail`；传入 `?include=tails` 可添加有界摘录（issue #1520 OPT-07）。

### 上传与列出用户输入 {#upload-list-user-inputs}
```
POST /api/files        # multipart: field "path" (optional subdir) + file parts
GET  /api/files        # list the acting user's uploaded inputs (recursive, ≤ 1000 entries)
```
上传保存在 `workspace/users/<user>/inputs/`（分块写入磁盘，单文件上限 8 GiB）。请求体不是可读 `multipart/form-data` 表单（无 boundary、content type 错误）时，以结构化 `{code, message, detail, suggestion}` 封装返回 `400 INVALID_MULTIPART`——绝不是 axum 纯文本提取器拒绝。成功解析有效 boundary 后，格式错误或中断的流改为 `413 UPLOAD_READ_ERROR`（读取普通字段值失败为 `400 UPLOAD_READ_ERROR`）；两种情况都会移除部分上传，绝不会静默报告为完整。

---

## 数据发现 {#data-discovery}

### 分析数据 {#analyze-data}
```
POST /api/data/analyze
Content-Type: application/json

{"paths": ["data/*.fastq.gz", "data/bams"], "max_depth": 2}
```
确定性文件扫描 + 格式推断 + 流水线推荐。返回 `{ files: [{ path, size, format, format_confidence, paired_with?, sample_name? }], summary, suggested_workflow }`。

每个 `paths` 条目都是工作区相对文件、目录或 glob（拒绝绝对路径和 `..`；目录允许末尾 `/`）。glob 针对真实文件展开；指定目录时递归遍历，最多深入该目录以下 `max_depth` 层（`0` = 仅直接文件；省略 = 2）。通过 glob 或目录遍历到达的条目回显为工作区相对路径；直接指定的文件回显客户端自己的文本。

**扫描器绝不跟随符号链接。** 显式指定的文件或目录本身是符号链接或经过符号链接时，返回 `400 DATA_ERROR`——消息只指出客户端提供的路径，绝不透露链接目标。目录遍历或 glob 展开期间，符号链接条目被跳过且绝不深入（literal prefix 为符号链接的 glob 直接被拒绝），因此外部树既不会被读取，也不会被指出。路径不存在、glob 无匹配或目录不可读也返回结构化 `400 DATA_ERROR`——端点绝不会为模式文本返回捏造行。格式检测使用**真实**文件的扩展名（`filename extension matching`，**不是 AI**）。`sample_name` 是去除双端标记（`_R1`/`_R2`、`_1.`/`_2.`）或已识别扩展名（`.fastq.gz`、`.fq.gz`、`.bam`、`.txt` 等）后的真实名称。没有双端标记且扩展名不在格式表中时，`sample_name` 为 `null`，而不是捏造 stem——`mystery.xyz` 报告 `null`，而 `mystery_R1.xyz` 仍报告 `mystery`，因为标记优先。`paired_with` 在扫描集合包含互为配对的一对文件且两者具有已检测、非 unknown 格式时回显配对路径；否则为 `null`。扫描**发现**超过 10 000 个**唯一**文件——包括很长的显式 `paths` 列表，而不仅是目录遍历和 glob；通过多个模式到达的文件或匹配多个 `**` 层的目录只计一次——会返回 `400`，绝不会静默截断列表。扫描**访问**超过 10 000 个唯一目录——即使目录中没有文件——同样返回 `400`：该上限限制扫描工作量，防止病态树在触及文件上限前使端点无限变慢。

### 参考基因组发现 {#reference-discovery}
```
POST /api/data/reference
Content-Type: application/json

{"genome": "hg38", "components": ["fasta", "gtf", "star_index"]}
```
查找已安装的参考基因组组件，并报告缺失组件及下载命令。`genome` 必须是匹配 `[A-Za-z0-9._-]+` 的纯构建名（不能是 `.`/`..`，不得包含 `..` 子串、路径分隔符、空白或控制字符）；每个组件必须是已知名称（`fasta`、`gtf`、`star_index`、`bowtie2_index`、`bwa_index`）或以字母数字开头的纯文件名（`[A-Za-z0-9][A-Za-z0-9._-]*`，不能以 `.` 开头，不得包含 `..` 或分隔符）。不安全的值会在探测任何参考基因组路径之前以 `400 REF_ERROR` 拒绝。

### 参考基因组状态 {#reference-status}
```
GET /api/data/reference/status
```
报告常见参考基因组的预期组件是否存在于标准 `/data/references/` 位置——它是上述 POST 发现的确定性对应界面。每种基因组的探测组件：`hg38` 和 `mm10` 检查 `genome.fa`、`star`（STAR 索引目录）和 `genes.gtf`；`mm39` 只检查 `genome.fa` 和 `star`（`[[references]]` 自动构建索引不需要注释）。至少一个探测组件存在时，基因组才计为 `installed`；磁盘上什么都没有的构建列在 `missing_genomes` 下。响应形状（`components` 是 `found` 的旧版别名——两者都携带磁盘上存在的绝对路径）：

```
{
  "installed": [
    { "genome": "hg38", "components": ["/data/references/hg38/genome.fa", "..."],
      "found": ["..."], "missing_components": ["..."] }
  ],
  "missing_genomes": ["mm39"],
  "missing": ["/data/references/mm39/genome.fa"],
  "download_commands": ["# mm39: stage the expected files under /data/references/mm39 (genome.fa, STAR index) ..."]
}
```

`download_commands` 提供的是暂存*指导*，不是可获取 URL：oxo-flow 不托管参考数据镜像。索引构建请引导用户使用工作流格式中的 `reference_dir` + `[[references]]` 自动构建。

### 数据感知 {#data-perception}
```
POST /api/data/perceive
Content-Type: application/json

{"paths": ["data/"], "description": "RNA-seq paired-end human samples"}
```
数据画像报告，可基于路径（与 `/api/data/analyze` **相同**的扫描器，具有相同 glob/目录/max_depth 语义）或自然语言描述构建。为“我有什么数据”面板提供支持。路径输入的失败关闭行为与分析数据完全一致：不存在/不可读路径或无匹配 glob 返回结构化 `400 DATA_ERROR`，绝不会返回带有捏造“Scanned N files”声明的 level-3 报告。存在但包含零文件的路径会诚实报告（level 3、`Scanned 0 files`、一条警告），不作任何格式/`paired_end`/adapter 声明。旧版 Level-1“从文件名推断”的回退已移除：它曾声称不存在的文件。

### Samplesheet 解析 {#samplesheet-parsing}
```
POST /api/data/samplesheet/parse
Content-Type: application/json

{"content": "sample,fastq_r1,fastq_r2,condition\nS1,a_R1.fastq.gz,a_R2.fastq.gz,ctrl"}
```
将粘贴的 CSV/TSV samplesheet 内容解析为标准列结构（`sample`、`fastq_r1`、`fastq_r2`、`condition`）。分隔符从表头行检测——制表符表示 TSV，否则为逗号（不支持分号分隔表，会拒绝而不是静默按逗号拆分）。列按表头**名称**映射，因此重排后的标准表能正确解析；未知列在 `detected_headers` 中回显。返回 `{ format: "standard", samples: [...], samples_count, detected_headers }`——这是从电子表格到 `[[sample_groups]]` 的桥梁。格式错误内容返回结构化 `400 INVALID_SAMPLESHEET`，绝不静默误解析：空内容、没有 `sample`/`sample_name` 列的表头、列数不齐的行、空样本 id，或**以引号开头**的字段（消息指出行号——表头为第 1 行）。有意不支持 RFC 4180 引号规则——以 `"` 开头的表头或值会被拒绝，而不是静默保留引号或拆分内嵌逗号（请以无引号形式重新导出表格）。未加引号字段**内部**的引号或反斜杠是字面数据并保留（如 `S"quote` 的样本 id 可解析；TOML 插入步骤会转义）。开头的 UTF-8 BOM 会被去除，只有表头的表解析为零个样本。

### 验证数据 {#verify-data}
```
POST /api/data/verify
Content-Type: application/json

{"tree": "inputs/delivery-2026-10", "md5_content": "d41d8cd98f00b204e9800998ecf8427e  raw/S1.fq\nd41d8cd98f00b204e9800998ecf8427e  raw/S2.fq\n"}
```
根据供应商 md5 sidecar 审计交付的数据树——这是 CLI `oxo-flow verify-data` 命令的 Web 部分。`tree` 为工作区相对路径（上传位于 `inputs/` 下，运行工作目录位于 `runs/<id>/` 下；拒绝绝对路径和 `..`）。sidecar 以标准 `md5sum` 文本格式内联提交，并由服务端暂存；CLI 子进程对每个文件流式计算 md5。

即使发现漂移也返回 HTTP 200——计数**就是**发现：

```
{
  "tree": "inputs/delivery-2026-10",
  "matched": 12, "mismatched": 1, "missing": 0, "extra": 1,
  "entries": [
    {"file": "raw/S1.fq", "status": "matched", "expected": "d41d...", "actual": "d41d..."},
    {"file": "raw/S2.fq", "status": "mismatched", "expected": "aa...", "actual": "bb..."},
    {"file": "raw/unlisted.txt", "status": "extra", "actual": "cc..."}
  ]
}
```

`status` 词汇：`matched`、`mismatched`（包括不可读文件，带 `note`）、`missing`、`extra`（存在但未列出——始终不合规）。`extra` 条目在两种情况下可能携带 `note` 而不是 `actual` 校验和：无法读取文件计算校验和，或完全无法遍历树的子目录（`tree walk failed` 说明——审计不完整，指定路径可能是目录，判定已按等效退出条件 `extra > 0` 失败）。空 `md5_content` 会提前被拒绝，返回 `400 INVALID_SIDECAR`（`md5_content is empty — provide the vendor sidecar text`）——Web 端点绝不会为空 sidecar 捏造全零审计。CLI 硬拒绝的 sidecar（格式错误行、重复路径、目录穿越）产生 `400 INVALID_SIDECAR`，以 CLI stderr 作为 `detail`。其他 HTTP 错误仅用于基础设施问题：`400 INVALID_TREE`（未知路径、目录穿越，或路径本身/经过用户根下的符号链接——与 `base_dir` 相同的租户根包含检查）、`500 VERIFY_ERROR`（进程启动失败或 CLI 输出无法解析）。错误使用结构化 `{code, message, detail, suggestion}` 形状。内联 sidecar 计入服务器默认约 2 MiB JSON 请求体上限（约 50k 条目）；更大的 sidecar 应按目录拆分。

---

## 模板 {#templates}

```
GET    /api/templates
POST   /api/templates
GET    /api/templates/{id}
DELETE /api/templates/{id}
```
内置和用户创建的流水线模板。系统模板只读。列表端点不接受过滤查询参数。

---

## 插件 {#plugins}

### 验证插件 {#validate-plugin}
```
POST /api/plugins/validate
Content-Type: application/json

{"manifest": {"name": "...", "version": "1.0", "plugin_type": "rule"}, "trusted_keys": {"key1": "hex..."}}
```
验证插件 manifest，并可选择针对受信密钥验证 HMAC 签名。返回 `{ valid, name, version, plugin_type, signature_valid, errors }`。

---

## AI（阶段 2——调用上述确定性 API） {#ai-phase-2-calls-deterministic-apis-above}

```
POST /api/ai/translate          # NL intent → validated .oxoflow (JSON response)
POST /api/ai/translate/stream   # Same, streamed over SSE (progress → done events)
POST /api/ai/explain            # Explain run failure + suggest fix (run owner or admin)
POST /api/ai/interpret          # Interpret results with caveats (run owner or admin)
POST /api/ai/optimize           # Optimize pipeline parameters (pipeline reader via id; owner-supplied TOML unaffected)
GET  /api/ai/config             # Get AI provider configuration (public; authenticated admins see provider/model)
POST /api/ai/config             # Update the shared provider (admin-only outside personal mode)
POST /api/ai/test               # Test the provider (admin-only outside personal mode)
GET  /api/ai/config/user        # The acting user's private provider config
PUT  /api/ai/config/user        # Set the acting user's private provider config
GET  /api/ai/config/server      # Server-level provider config (admin-only outside personal mode)
PUT  /api/ai/config/server      # Set the server-level provider config
GET  /api/ai/config/effective   # Shared runtime + per-tier provenance (a caller's private row overrides it for that caller; endpoint/model redacted for non-admins)
GET  /api/knowledge/tools       # Tool catalog the AI can call
GET  /api/knowledge/skills      # Skill catalog the AI can follow
```

两个知识端点都接受 `?q=<query>&limit=<1-50>`（默认 20）。`/api/knowledge/tools` 将空 `q` 视为浏览：返回前 `limit` 个 Bioconda 条目。`/api/knowledge/skills` 对查询分词并按相关性排序（稀有词优先）；空或无匹配的 `q` 返回空 `skills` 数组——`total` 始终是完整目录大小，而不是命中数。

翻译端点接收 `{ "intent": "<natural-language description>", "context": { "data_analysis_id": "<uuid>" } }`——`intent` **必填**（只发送 `prompt` 字段会反序列化失败）；`context` 可选。

提供商在请求路径上构造。如果提供商的带超时 HTTP 客户端无法在运行时初始化（TLS/传输初始化失败），请求返回结构化 `500 {code: "AI_PROVIDER_INIT_FAILED"}` 封装，而不是使处理器任务 panic；`detail` 只携带净化后的错误类别——绝不包含端点 URL 或凭据——`suggestion` 指向服务器的 HTTP/TLS 运行时。每个成功构造的客户端保留 10 秒连接超时和 `OXO_FLOW_AI_TIMEOUT_SECS` 请求超时。

`POST /api/ai/test` 需要 JSON 请求体——无需覆盖时发送 `{}`（无请求体的请求返回 `400 INVALID_BODY`）。探测忽略请求体中的提供商字段；它测试解析后的运行时提供商（或在固定禁用状态下不发起连接，返回 `provider: "disabled"`）。请求体在 OpenAPI 规范中记录为 `AiConfigRequest`。

`POST /api/ai/translate`（非流式变体）为**整个**生成过程——每一轮工具和验证——设置 `OXO_FLOW_AI_TIMEOUT_SECS` 预算（默认 300 秒）。路由预算比提供商客户端的逐请求超时提前 1 秒触发，超时类提供商错误也分类为同一响应，因此无论哪个计时器先到期，都遵循已记录的响应。预算到期时返回 `504 {code: "AI_TIMEOUT"}` 和标准 `{code, message, detail, suggestion}` 响应体，`suggestion` 指出对应配置项。预期耗时更长的生成请使用 `POST /api/ai/translate/stream`：SSE 路由不受此总预算限制。客户端在生成中途断开连接会翻转本次生成的取消标志；编排器在下一个取消点停止，并归档一条 `Failed` 会话，原因为 `cancelled by caller`（不再发起后续提供商调用，流也不会重复归档）。

`POST /api/ai/explain`、`POST /api/ai/interpret` 和 `POST /api/ai/optimize` 在相同的非流式路由预算（`OXO_FLOW_AI_TIMEOUT_SECS`）下执行其单次提供商调用：路由预算用尽或超时类提供商错误返回 `504 AI_TIMEOUT`（`detail` 中给出最后尝试的提供商和模型），其他提供商失败返回 `400` 及对应路由的 `AI_EXPLAIN_ERROR`、`AI_INTERPRET_ERROR` 或 `AI_OPTIMIZE_ERROR` 代码和净化消息（指明提供商与归因类别，例如 `provider error (HTTP 500)`）。原始提供商错误——端点 URL、上游响应体——仅保留在服务器 DEBUG 日志。聊天提供商失败在 JSON 路由（`CHAT_ERROR`）和 SSE `error` 事件中同样净化。

### 翻译提供商归因与回退 {#translate-provider-attribution-and-fallback}

翻译端点是唯一具有跨提供商回退链的 Web AI 界面（聊天只解析一次当前用户的提供商）。默认（`auto`）链为：当前用户的提供商 → 配置的运行时提供商 → 环境发现的 Claude/OpenAI/Ollama（当运行时本身是 OpenAI 家族提供商——`openai` 或 `openai-responses`——时跳过环境发现的 OpenAI 候选，因为两者共享 `OPENAI_API_KEY`）。每个成功响应（JSON 请求体和 SSE `done` 载荷）都在现有载荷旁携带附加归因字段：

```json
{
  "provider": "openai",
  "model": "qwen3.8-flash-next-nothink",
  "fallback_used": true,
  "attempts": [
    { "provider": "openai", "model": "qwen3.8-flash-next-nothink", "success": false,
      "reason": "provider error (HTTP 502)" },
    { "provider": "claude", "model": "deepseek-flash[1m]", "success": true, "reason": null }
  ]
}
```

`provider`/`model` 指出实际生成返回流水线的后端，`fallback_used` 仅在前一个提供商失败时为 true，`attempts` 保留顺序和每个失败原因。缓存命中返回原生成的归因。翻译请求缓存以结构化的 `(user_id, intent, data_summary)` 元组为键，并在 AI 配置变更时清空——共享/运行时变更清空全部条目，用户自己的变更清空该用户的条目——因此配置变更后绝不会继续提供变更前生成的流水线（issue #1783）。每次回退都记录 WARN，指出源/目标提供商、模型和先前失败。所有尝试失败时，`400 AI_TRANSLATE_ERROR` 消息指出最后一个提供商/模型和编排器原因（例如 `Agent exceeded max rounds (10)`）。提供商侧超时的 `504 AI_TIMEOUT` `detail` 指出最后尝试的提供商；整个路由预算到期时返回通用 504 详情（在知道最后尝试之前链 future 已被丢弃）。

**已计费尝试是终态。** 可能已经向提供商计费的失败——超过最大轮次、空或无效响应、工具错误（`AiError::may_have_billed`）——会停止链，而不是尝试下一个候选，从而第二个凭据不会为一次生成重复付费。只有没有完成证据的失败才会继续：网络错误、认证失败、限流、HTTP 5xx 和超时。这就是上例使用 502 的原因：`Agent exceeded max rounds` 尝试之后不能接成功回退，请求以链耗尽的 `400` 结束。

这些字段、尝试、日志和错误中绝不包含 API 密钥或端点 URL。传输/HTTP 失败在进入 `attempts[].reason`、400 消息或 WARN 日志之前，被归约为净化类别（`network error`、`authentication failed`、`provider error (HTTP 502)`、`request timed out`、`Agent exceeded max rounds (N)` 等）——reqwest 携带 URL 的 `Display` 文本绝不会到达调用方。

设置 `OXO_FLOW_AI_FALLBACK=disabled` 可将链限制为第一个可用提供商（当前用户的，否则运行时）——这样显式提供商固定就不能花费另一套凭据。仅设置显式 `OXO_FLOW_AI_PROVIDER` **不会**禁用链（默认 `auto` 为韧性保留它），因此此配置项才是绝对固定开关。无法识别的值会警告并保持 `auto`。为向后兼容，默认仍为 `auto`。

`GET /api/ai/config` 保持公开以便匿名发现功能：personal 模式外（team/hpc）的非管理员调用方——包括匿名调用方——只收到 `{provider: "", model: null, api_url: null, is_configured}`。personal 模式完全没有登录（loopback、单本地用户），因此调用方始终收到未脱敏载荷——这是 SPA 设置页面依赖的例外。提供有效凭据会选择正常认证，因此管理员能看到配置的提供商、模型和 URL（绝不会看到 API 密钥）；无效凭据返回 `401`，而不是静默降级为脱敏的匿名载荷。

`POST /api/ai/test` 报告解析后的后端**和**实际探测的模型：`{success, message, provider, model}`。只有在未解析到提供商时 `model` 才为 `null`（固定禁用路径）；在 personal 模式下绝不脱敏，因为本地操作者已经看到完整配置。该端点在 personal 模式外仅管理员可用（探测会花钱），因此模型 id 绝不会暴露给无特权调用方。API 密钥和密钥前缀绝不返回。

### 提供商元数据按角色限制 {#provider-metadata-is-role-gated}

personal 模式外，提供商元数据仅管理员可见：

- `GET /api/ai/config` 是公开发现界面，并保持最严格的脱敏：匿名和非管理员调用方只收到 `is_configured`（`provider: ""`、`model: null`、`api_url: null`）；已认证管理员看到完整解析配置。
- `GET /api/ai/config/effective` 需要认证。非管理员 `user`/`viewer` 调用方收到解析链的提供商**名称**和启用状态，但 `effective.model`、`effective.api_url`、`tiers.env_model`、`tiers.env_url`、`tiers.server_model`、`tiers.server_api_url`、`tiers.user_model` 和 `tiers.user_api_url` 均为 `null`——端点 URL 标识内部 AI 代理/网关，模型 id 披露提供商形态。管理员收到完整链。
- `GET /api/ai/config/user` 完整返回调用方自己保存的行（这是他们自己的配置）。不存在逐用户行时，端点镜像**共享**运行时；对非管理员，镜像的 `api_url` 和 `model` 以相同方式脱敏。其 `effective_configured` 标志是调用方有效的可用状态（见下文），按当前调用方自身解析计算，因此从不脱敏。
- `GET /api/ai/config/server` 和 `PUT /api/ai/config/server` 仅管理员可用（否则 `403 ACCESS_DENIED`），仅运行时的 `POST /api/ai/config` 亦然。`PUT /api/ai/config/user` **不**做管理员限制：它只写当前用户自己的行（personal 模式外，非管理员的保存会持久化但不应用于共享运行时——`applied_to_runtime: false`）。
- 这些端点绝不返回 API 密钥或密钥前缀。

无法使用的非 disabled 逐用户行会失败关闭：需要密钥的行若存储密钥缺失、为空或无法解密，或行的提供商名称未知，会解析为 Noop/disabled 提供商而不是借用共享运行时，因此聊天和单提供商操作返回 `503 AI_NOT_CONFIGURED`，translate 也对该调用方拒绝共享回退候选。`disabled` 行仍回退到共享运行时。接受的提供商名称为 `claude`、`openai`（Chat Completions）、`openai-responses`（Responses API）、`deepseek`、`ollama` 和 `disabled`；`openai-responses` 与 `openai` 一样需要 `OPENAI_API_KEY`，且仅显式选择——自动检测绝不会根据 `OPENAI_API_KEY` 选择它。`GET /api/ai/config/user` 从解密后的非空凭据推导 `api_key_set` 和 `is_configured`（无密钥的 `ollama` 无需密钥即视为已配置；`disabled` 和不可用密钥不算），其无行情形镜像共享运行时并报告 `api_key_set` 为 false。顶层 `configured` 字段报告该已存行状态（含无行镜像；`OXO_FLOW_AI_PROVIDER=disabled` 下为 `false`），而新增的 `effective_configured` 字段回答当前调用方此刻是否能解析到可用提供商——通过 `POST /api/chat/send` 所用的同一逐用户解析（`resolve_provider_for`：调用方自己的可用行，否则共享运行时回退，否则 Noop；固定禁用、失败关闭的无密钥行、未知提供商或未配置的共享运行时都得到 `false`）。因此当共享运行时可用时，`disabled` 逐用户行报告 `configured: false` 而 `effective_configured: true`；team 非管理员自己保存的密钥则报告 `effective_configured: true`，即使共享运行时仍未配置。`GET /api/ai/config/server` 在已存行指定受支持的需要密钥的提供商且凭据缺失、为空、无法解密，或提供商名称未知时报告 `requires_reauth` 为 true 并给出说明性 `message`，以便设置页面请求重新输入。

personal 模式是 loopback 单用户（无角色），因此本地调用方保留未脱敏视图——这是 SPA 设置页面依赖的例外。`GET /api/ai/config/effective` 以正常 `401` 认证门禁拒绝未认证调用方。

配置端点形成三级解析链：用户私有提供商覆盖服务器全局提供商，后者覆盖环境变量。`GET /api/ai/config/effective` 显示层级来源和共享运行时：`effective` 是进程全局注册表——调用方**没有**私有行时使用的提供商；有已保存私有行的调用方改为解析该行（`provider_for()`），因此 `effective` 不一定是该调用方请求会使用的提供商。每个 `tiers.*` 条目从其自身来源读取——`tiers.user_*` 来自调用方数据库行，`tiers.server_*` 来自共享的 `user_id IS NULL` 数据库行（绝不来自可能携带环境或逐用户覆盖的活动运行时），`tiers.env_*` 来自运行时使用的同一提供商特定环境解析（`OPENAI_MODEL`——`openai` 与 `openai-responses` 共享，`ANTHROPIC_MODEL`、`OLLAMA_MODEL`、`OXO_FLOW_AI_MODEL`、对应的 base-URL 变量和 `OXO_FLOW_AI_PROVIDER`；凭据自动检测在未显式选择时补全提供商名称）。环境层级只报告环境提供的值——提供商内置默认模型或端点绝不会归因于它——即使凭据尚不存在，显式选择的环境提供商也会报告（因此 `tiers.env_provider` 可以指定提供商，而 `effective` 仍为 `disabled`）。`effective.model` 是活动后端实际构造时使用的模型：显式配置模型优先，否则报告环境覆盖（`ANTHROPIC_MODEL`、`OPENAI_MODEL`、`OLLAMA_MODEL`、`OXO_FLOW_AI_MODEL`）或提供商默认值——只有未配置提供商时才为 `null`。`GET /api/ai/config` 返回相同的解析模型。API 密钥绝不回显——逐用户配置行以 `api_key_set` 代替。只有配置 `OXO_FLOW_MASTER_KEY` 时，行才在静态存储中加密；没有它时，本地数据库使用已记录的明文兼容模式。

有意不提供 DELETE 端点：重置层级意味着通过相同 PUT 端点保存 `provider: "disabled"`。禁用的用户层级行使该用户回退到共享运行时；禁用的服务器层级行使共享运行时禁用（通过相同重配置路径立即生效，下次启动恢复该行时再次生效）。PUT 请求体中省略 `provider` 默认为 `"disabled"`，因此只切换开关的保存必须携带当前提供商（内置设置页面正是如此）。

内置设置页面的主要 **Save** 按钮感知角色和状态：管理员（及 personal 模式本地操作者）写入持久化的共享层级 `PUT /api/ai/config/server`，服务器同时将其应用于运行时，然后通过 `PUT /api/ai/config/user` 同步当前用户的私有行——因为 `provider_for()` 对该调用方请求优先使用私有行，而 personal 模式启动恢复优先使用伪用户 `"default"` 行（team/hpc 模式只读取服务器行——`user_id IS NULL`——因此名为 `default` 的用户绝不会在重启后成为共享运行时提供商）。服务器保存本身也会把共享值镜像到当前用户行（personal 模式的 `"default"` 行，或 team 管理员的私有行），同时保留该行的高级开关，因此共享保存后两个层级立即一致（仅 API 客户端也获得相同一致性）。之后的用户层级保存——高级选项按钮或任何 API 客户端——仍可使私有行分叉，该层级保留已记录的逐调用方优先级。主要 Save 是显式共享配置操作：它也会覆盖当前用户已设为 `provider: "disabled"` 的私有行（personal 回退标记）。

空密钥契约明确且适用于**两个** PUT 端点：空 `api_key` 表示**仅当持久行指定同一提供商且该密钥解密为非空凭据时保留已存密钥**。空密钥切换提供商没有可复用密钥，因此一家供应商的凭据绝不会发送到另一家的端点，且切换会用空值覆盖任何陈旧密钥。在共享层级，personal 模式仍可在已存密钥属于请求提供商时提升当前伪用户的密钥；否则服务器层级以 `400 AI_KEY_REQUIRED` 拒绝（管理员必须输入密钥）。在用户层级，`PUT /api/ai/config/user` 对需要密钥的提供商在 personal 和 team 两种模式下都以 `400 AI_KEY_REQUIRED` 拒绝空密钥，除非已存行是同一提供商且持有可用密钥。无密钥提供商（`ollama`）和 `disabled` 豁免；保存其中任一都会存储空凭据并清除先前提供商遗留的陈旧密钥。需要密钥的提供商绝不会静默接受无密钥行，因为启动恢复会跳过这些行，已保存的共享提供商将会丢失。

非管理员 `user`/`viewer` 只通过 `PUT /api/ai/config/user` 写自己的行，绝不调用仅管理员的运行时端点 `POST /api/ai/config`。内置 SPA 通过一个共享辅助函数以调用方有效状态门控其 AI 入口（Dashboard 的 AI 卡片，以及 `/chat` 和编辑器助手中的聊天输入框）：它读取 `GET /api/ai/config/user` 并优先采用 `effective_configured`（缺少该字段时回退到 `configured`），仅在用户调用失败时回退到 `GET /api/ai/config` 的共享 `is_configured`，两者都失败时失败关闭（`false`）并禁用 UI。两个 PUT 响应都携带 `{status, provider, applied_to_runtime, disabled_by_env}`——在 `OXO_FLOW_AI_PROVIDER=disabled` 下，行仍持久化而 `applied_to_runtime` 保持 `false`，页面报告“已保存但被固定”状态，而不是把固定当作保存失败。

主要 Save 跨层级**不是事务性的**：共享层级写入后，如果 personal/admin 镜像写入（或 SPA 第二次 PUT）失败，处理器返回错误，而共享行和运行时保留新值。状态可恢复——下次 Save 会重写两个层级——且不尝试回滚；共享层级是主写入。

提供商名称在任一配置端点写入存储**之前**验证。不支持的名称返回 `400 INVALID_AI_PROVIDER`，现有配置保持不变。如果存储成功但运行时无法激活新提供商，端点返回 `500 AI_RECONFIGURE_FAILED`；持久行在下次启动仍可用，但调用方必须修正提供商设置，而不是假设运行中的进程已切换。

`api_url` 在任一配置端点写入存储**之前**经过 SSRF 筛查（issue #1779）：`PUT /api/ai/config/user`、`PUT /api/ai/config/server` 和 `POST /api/ai/config` 以 `400 INVALID_AI_API_URL` 拒绝非 `http(s)` 协议、`localhost`/`.localhost`/`.local`/`.internal` 主机，以及处于禁止地址空间的字面 IP（loopback、私有、链路本地、未指定、组播、广播、CGNAT、ULA、NAT64、6to4 及 IPv4 映射形式）——结构化 `suggestion` 会指出 `OXO_FLOW_AI_FETCH_ALLOW` 豁免与 personal 模式规则，且已存行保持不变。该筛查是纯语法、不做 DNS 解析的（保存绝不解析主机）。team/hpc 模式拒绝 loopback；**personal 模式继续允许 loopback**（单用户本地部署及其文档化的本地 Ollama 端点）。`OXO_FLOW_AI_FETCH_ALLOW` 中列出的每个主机在任意模式下都豁免。同一筛查作为纵深防御也运行在 `resolve_provider_for`（不允许的已存 URL 失败关闭为 Noop，不回退共享运行时）和 `restore_ai_config_from_db`（跳过不允许的已存行）中，且提供商 HTTP 客户端绝不跟随重定向（`reqwest::redirect::Policy::none()`），因此响应 3xx 的公共端点无法变成对内部目标的同源探测。操作者可信的环境变量（`OXO_FLOW_AI_API_URL`、`OPENAI_BASE_URL`）和 CLI 不在该筛查范围内。

启动恢复（`restore_ai_config_from_db`）从存储读取其提供商行。该读取的存储错误会记录警告（仅含驱动错误——绝不含行的 URL、模型或密钥），并让其余配置层级（平台文件、环境变量）继续生效；它绝不会用部分数据重配置运行时。

### 固定禁用 AI（`OXO_FLOW_AI_PROVIDER=disabled`） {#pinned-disabled-ai-oxo_flow_ai_providerdisabled}

显式 `disabled` 是操作者级开关：优先于所有配置层级和所有运行时更新。设置期间：

- `POST /api/ai/config`（对 `provider`/`api_url`/`model`/`api_key` 而言仅运行时——应用到活跃注册表是其唯一效果；CLI 配置文件保留其提供商、端点、模型和凭据，只持久化其采样 `temperature`，issue #1785）返回 `409 AI_DISABLED_BY_ENV`，使用标准 `{code, message, detail, suggestion}` 形状。
- `PUT /api/ai/config/server` 和 `PUT /api/ai/config/user` 仍持久化该行并返回 `200`，带 `applied_to_runtime: false`（前提是保存满足上述空密钥契约——需要密钥的提供商若没有可用的已存/请求密钥，即使固定期间也返回 `400 AI_KEY_REQUIRED`）：设置页面保持可用，保存的配置在解除固定并重启后生效，但被固定的运行时绝不会重配置。
- `POST /api/ai/test` 返回 `200`，带 `success: false`、`provider: "disabled"`、`model: null`，消息说明未尝试连接。不解析提供商，也不构造 HTTP 客户端。
- `GET /api/ai/config` 和 `GET /api/ai/config/effective` 报告 `provider: "disabled"` / `is_configured: false`。逐用户和服务器读取增加 `disabled_by_env: true`，并将有效 `configured` 报告为 `false`（逐用户读取还报告 `effective_configured: false`，因为该固定将所有调用方解析为 Noop）；仍返回已存行，以便设置页面显示保存内容。
- 生成、聊天、explain、interpret 和 optimize 继续返回 `503 AI_NOT_CONFIGURED`。

解除固定需要不带该变量（或带提供商名称）重启服务器；设置期间，仅运行时配置保存（`POST /api/ai/config`）被拒绝，不会排队。

### CLI 配置文件绝不会被 Web 配置改写 {#the-cli-config-file-is-never-rewritten-by-web-configuration}

Web 服务器在其自身的层级（数据库行、平台配置文件、环境变量）中拥有采样配置，但绝不拥有 CLI 配置文件 `~/.oxo-flow/ai_config.json`（issue #1785）。所有源自 Web 的注册表重配置——`POST /api/ai/config`、`PUT /api/ai/config/server`、`PUT /api/ai/config/user`（应用于运行时后）、启动时的 `restore_ai_config_from_db`，以及平台 `[ai]` 层级——都**只持久化该文件的采样 `temperature` 字段**。它绝不写入或清空 `provider`、`api_url`、`model` 或 `api_key`：操作者保存的 CLI 提供商、端点、模型和密钥在每次 Web 保存、DB 恢复和启动层级之后都逐字节保留，下一次 `oxo-flow ai ...` CLI 调用继续解析该已保存提供商。

窄写入器的契约：已存在的 JSON 对象保留所有其他字段的原值，只设置 `"temperature"`（值已相等，或清除时已是 `null`/缺失，则不改写文件）；缺失的文件会以原子方式创建为仅含温度字段的配置（`{"provider":"","api_key":"","api_url":"","model":"","temperature":v}`），其空 `provider` 读回时视为“无已保存提供商层级”（见 AI CLI 参考中的 `AiConfig::from_global_file` 空提供商静默规则）；文件缺失时清除温度是空操作，绝不创建文件。不可读、无效 JSON 或非对象文件保持不动并发出警告，无效温度绝不写入。CLI 自身的 `oxo-flow ai setup` 仍是该文件 provider、端点、模型和凭据字段的唯一写入者。

详情见 [AI 翻译层](ai-translation.md)。

---

## 聊天（v0.8 AI Companion） {#chat-v08-ai-companion}

```
POST /api/chat/send        # Streamed chat over SSE
POST /api/chat/send/json   # Same, single JSON response
GET  /api/chat/sessions    # The acting user's chat sessions (most recent 20)
```

**聊天会话持久化为 best-effort**：完整回复会持久化到聊天会话存储，即使该写入失败端点仍成功——失败记录为警告。会话存储不可用或读取失败时，`GET /api/chat/sessions` 返回空列表（并记录一条包含用户与错误的警告，issue #1784），因此空历史不能证明没有发生对话。SSE/JSON 响应仍是当前轮次的事实来源；`done` 事件的 `message` 重复聊天模式回复，因此丢失流帧不会留下空气泡。

### 意图路由 {#intent-routing}

聊天请求在任何生成工作之前，由确定性关键词/模式分类器（`domains/chat/intent.rs`）分类——没有额外模型调用，因此路由绝不会让请求的 token 成本翻倍。决策通过 `mode` 字段返回：

| 模式 | 触发条件 | 行为 |
|------|---------|----------|
| `pipeline` | 流水线词汇（workflow/pipeline/rules/TOML/DAG、组学实验、文件格式、工具名）；产品名加工作流产物或生产提示（“generate an oxo-flow workflow for X”）；以生产动词（build/create/design/generate/write/convert/translate 等）开头的**祈使句式**请求，或带有“for me”；运行诊断措辞；附带 `data_paths`/`samplesheet`；或显式 `run_id` 范围 | 现有 `PipelineGenAgent` 循环：已验证 `.oxoflow` TOML，以及 `toml_content`、`rules` 和 `dag` |
| `chat` | 问候/闲聊；任何非祈使句式的**疑问句式**轮次——以 `?` 结尾，或以 what/why/how/where/who/is/are/does/can/explain/tell-me 开头——即使提到产品或流水线词汇；没有工作流产物的使用动词（run/execute/update/edit/add/show）；元指令（“Reply with the single word OK.”） | 一次纯文本补全；`message` 携带回复；**不**生成流水线 |

分类器规则按顺序如下：

- 单独的产品名（`oxo-flow` / `oxoflow`）**不是**流水线意图。只有同一消息还带有工作流产物（“oxo-flow workflow”）或生产提示（build/create/generate/write/design/convert/translate 等）时才计入。“run oxo-flow”和“I want to run oxo-flow”是聊天。
- 疑问句式即使提到流水线词汇或产品也是聊天，除非它同时是祈使句式。“What is a pipeline?”、“How do I build a pipeline?”、“Can you explain how to build a pipeline?”、“Does oxo-flow update automatically?”和“Can oxo-flow edit workflows?”是聊天；“Build me a pipeline?”、“generate an oxo-flow workflow for X”和“Can you build a pipeline for me?”是生成（以生产动词开头或明确说“for me”）。
- 弱操作动词——run、execute、update、edit、add、show——只有在紧邻实际工作流产物**且**不是疑问句式时才意味着生成：“run my samples”和“show me my data”是聊天，而“run my workflow”和“update my workflow”是生成。
- 开头的礼貌标记（`please`）是透明的：它不是疑问词，也不会遮住后面的动词。“Please build a pipeline”、“Please run my workflow”和“Please update my workflow”是生成；“Please explain how to build a pipeline”仍是聊天。

`context.data_paths` / `context.samplesheet` 和请求级 `run_id` 始终强制生成（数据分析和运行诊断需要工具循环）。`context.intent` 只是流水线标签提示——绝不改变路由，因此 SPA 页面名称不能把对话轮次变成流水线。运行诊断措辞（“why did my run fail?”）在疑问覆盖之前检查，因为它需要工具循环。

### `POST /api/chat/send/json`——响应形状 {#post-apichatsendjson-response-shapes}

聊天意图（一次提供商补全，无工作流）：

```json
{ "mode": "chat", "message": "OK" }
```

流水线意图（现有字段不变；新增 `mode`）：

```json
{
  "mode": "pipeline",
  "pipeline_id": "…",
  "toml_content": "[workflow]\n…",
  "intent": "RNA-seq analysis",
  "data_report": null,
  "validation": { "valid": true, "errors": [] },
  "rules": [ … ],
  "dag": { "nodes": [ … ], "edges": [ … ], "parallel_groups": [ … ] }
}
```

聊天提供商失败在所有传输上都经过净化：JSON 路由返回 `400 CHAT_ERROR`，消息指明提供商和归因类别（例如 `provider error (HTTP 500)`），SSE `error` 事件携带相同的净化文本。提供商客户端超时在 JSON 路由上归类为路由的 `504 AI_TIMEOUT` 响应；完整提供商错误仅保留在服务器 DEBUG 日志。

### `POST /api/chat/send`——SSE 事件契约 {#post-apichatsend-sse-event-contract}

流以 `ready` 握手开始，然后将真实 agent 循环（工具轮次、验证轮次）作为类型化事件转发：

| 事件 | 载荷 | 含义 |
|-------|---------|---------|
| `ready` | `{keepalive_secs, idle_timeout_secs, mode}` | 握手，在第一次提供商调用前发送。`keepalive_secs` 是注释帧间隔；`idle_timeout_secs`（`3 × keepalive_secs`）是**客户端看门狗预算**——静默超过此时间意味着连接已死亡（代理可能静默断开），客户端必须中止并提供重试，而不是无限等待。`mode` 是意图路由（`chat` 或 `pipeline`），客户端可预先选择渲染器。 |
| `status` | `{message}` | 人类可读阶段（`planning`、`executing tools`）。仅流水线模式。 |
| `progress` | `{round, max_rounds, step, tool, elapsed_ms, prompt_tokens, completion_tokens}` | 结构化循环进度，在每个阶段边界发出：`step` 为 `plan`、`generate`、`tool`（`tool` 指出正在运行的工具）或 `validate`。`elapsed_ms` 从循环开始计时；token 数累计。客户端据此区分“慢”与“死”。仅流水线模式。 |
| `tool_call` | `{name, args}` | 模型请求有依据的工具调用。仅流水线模式。 |
| `tool_result` | `{name, summary}` | 工具完成；`summary` 是截断预览（错误也在这里传递）。仅流水线模式。 |
| `text` | `{chunk}` | 一轮完整响应（未实现 token 级流式输出）。流水线模式会在助手随工具调用返回的叙述文本（位于 `executing tools` 状态之前）以及最终回复时发出；`chat` 模式下携带整个纯文本回复。 |
| `action` | `{action_type, data}` | 结构化操作——`pipeline_ready` 携带已验证 TOML 及验证结果。仅流水线模式；聊天轮次绝不发出。 |
| `error` | `{code, message}` | 终态失败（`CHAT_ERROR`、`AI_NOT_CONFIGURED`、`EMPTY_MESSAGE`）。流水线模式下循环中止，其记录以 `outcome: "Failed"` 和原因归档。 |
| `done` | `{session_id, mode, rounds, prompt_tokens, completion_tokens}` / `{session_id, mode: "chat", message}` | 终态成功标记。流水线模式：始终在 `action` 后发送，客户端在此停止读取。聊天模式：`message` 重复完整回复（因此丢失 `text` 帧不会留下空气泡），并省略 token 计数。提前的 `EMPTY_MESSAGE` / `AI_NOT_CONFIGURED` 错误路径也以 `{session_id, mode}` 结束。 |

传输行为：

- 保活**注释帧**（`: ping`）每 15 秒发送。它们不是事件，但确实占用网络字节——不活动看门狗必须将其视为流量，以免中断缓慢但健康的生成（8–14 分钟运行很正常）。
- 每个提供商请求受 `OXO_FLOW_AI_TIMEOUT_SECS` 限制（默认 300 秒）。停滞端点会在该预算内产生 `error` 事件，绝不会无限挂起。
- 客户端在生成中途断开会翻转循环的取消标志；编排器在提供商调用之间和每个工具之前停止，而不是浪费无人阅读的付费轮次。中止运行会归档（见下文）。
- 浏览器看门狗由 `ready.idle_timeout_secs` 推导；到期时客户端中止 fetch，渲染错误并提供 Retry 操作，并重新启用发送按钮。
- `POST /api/chat/send/json`（非流式变体）受与 `POST /api/ai/translate` 相同的整段生成路由预算约束（见上文 AI 章节）：每轮工具和验证都计入 `OXO_FLOW_AI_TIMEOUT_SECS`（默认 300 秒），比提供商客户端逐请求超时提前 1 秒触发，到期返回 `504 {code: "AI_TIMEOUT"}`。上述 SSE 路由不受此总预算限制；预期耗时更长的生成请使用它。

### 聊天会话归档 {#chat-session-archives}

每次 agent 循环运行——成功或中止——都持久化到 `.oxo-flow/ai_sessions/` 下的 `<timestamp>-<command>-<id>.json`；设置 `OXO_FLOW_AI_SESSION_DIR` 可重定向归档目录（测试和 CI 将其指向临时目录，使运行绝不写入操作者的真实归档）。成功生成归档 `outcome: "Success"`；失败运行归档 `outcome: "Failed"` 并带 `error` 原因（事后记录）。被 JSON 路由总预算中止的运行（`504 AI_TIMEOUT` 路径）也以超时原因归档 `outcome: "Failed"`——路由计时器在编排器 future 自行归档失败之前将其丢弃，因此路由写入合成记录。写入采用同目录临时文件 + 原子 rename，读者绝不会观察到截断文件。清理只回收超过十分钟的归档，因此新失败记录——或操作者正在检查的文件——绝不会被并发写入者轮换掉。流式路由（`POST /api/chat/send` 与 `POST /api/ai/translate/stream`）上的客户端断开会取消 agent 循环并持久化一条 `Failed` 归档，原因为 `cancelled by caller`——流式翻译路由自 issue #1782 起同样如此。聊天意图回复不运行 agent 循环，因此不产生归档；它们像其他助手消息一样追加到聊天会话存储。

### AI 提供商探测 {#ai-provider-probe}

`POST /api/ai/test` 是 **single-flight**：并发调用方共享一次出站提供商往返（排在异步互斥锁后），10 秒内的结果被复用。探测直接调用提供商，绝不写入 `ai_sessions` 归档，因此重复设置检查不会污染审计轨迹或触发提供商限流器。

---

## OAuth {#oauth}

```
POST /api/auth/oauth/authorize   # Begin the OAuth flow → provider authorize URL
POST /api/auth/oauth/callback    # Provider callback → session token
```

重定向 URI 优先使用设置后的 `OXO_FLOW_OAUTH_REDIRECT_URI`；否则默认值由服务器实际绑定的端口推导——`http://localhost:{bound_port}/api/auth/oauth/callback`（`oxo-flow serve` 默认 8080，`oxo-flow-web` 默认 3000），仅在尚未绑定端口时回退到 3000 常量 `http://localhost:3000/api/auth/oauth/callback`（见 `AGENTS.md` 环境变量表）。两个端点使用相同优先级解析它——显式请求值、环境变量、绑定端口默认值——回调可将其回显为 `redirect_uri`；回调呈现的值必须与签发 state 时使用的值相等。

### State 绑定与一次性使用 {#state-binding-and-single-use}

`POST /api/auth/oauth/authorize` 签发 CSRF `state`，在服务端绑定到 `(provider, redirect URI, issued-at timestamp)`。回调在任何令牌交换之前，通过一次原子删除验证**并消费**它：

- 未知、格式错误或已消费（重放）的 state → `400 {code:"OAUTH_INVALID_STATE"}`；
- 超过 10 分钟 TTL 的 state → 带“expired”消息的 `400 {code:"OAUTH_INVALID_STATE"}`；
- 为不同提供商或不同重定向 URI 签发的 state → `400 {code:"OAUTH_STATE_MISMATCH"}`。

不匹配的绑定仍会消费 state：它绝不能重试，两个并发回调也绝不能同时验证同一个值。

### 浏览器绑定 {#browser-binding}

state 还绑定到发起流程的浏览器，从而封堵登录 CSRF 变体：攻击者发起授权流程、取得有效 state，再诱骗另一浏览器完成回调：

- `POST /api/auth/oauth/authorize` 为每次流程生成随机绑定值，并以 `oxoflow_oauth_binding` cookie 返回——`HttpOnly`、`SameSite=Lax`、`Path` 限定于 OAuth 路由（请求路径的父路径，如 `/api/auth/oauth`）、`Max-Age=600`（state TTL）。只有面向浏览器的回调 origin 为 https 时才添加 `Secure`；纯 HTTP localhost 部署绝不携带它，因为浏览器会在 HTTP 上丢弃 `Secure` cookie。原始值绝不出现在响应体中；只有其 SHA-256 摘要与 state 行一起存储（`oauth_states.binding_hash`，SQLite 和 PostgreSQL 均有幂等迁移）。
- `POST /api/auth/oauth/callback` 要求 cookie 哈希与已存绑定一致。缺失、不匹配或空绑定——以及迁移前写入的历史行（空摘要）——返回与提供商/重定向不匹配相同的 `400 {code:"OAUTH_STATE_MISMATCH"}`。浏览器绑定不匹配时不会说明哪个组件失败；绑定先于提供商/重定向检查，原因正在于此。（提供商和重定向检查本身会指出预期值，这是有意设计——使配置错误可诊断。）
- 绑定不匹配仍会消费 state（一次性）。处理器生成的回调响应在成功和失败时都清除 cookie；被请求体提取拒绝的请求（格式错误 JSON → `400 INVALID_BODY`）在处理器之前回答，因此该短期 cookie 直接过期。

内置 SPA 没有 OAuth 登录 UI。实现这两步的浏览器客户端必须使用同源请求，使浏览器自动存储并返回 cookie；非浏览器 API 客户端必须从授权响应捕获 `Set-Cookie` 值，并在回调请求中发送。

范围：这证明回调只能完成由呈现相同绑定值的浏览器发起的流程——测试拒绝跨浏览器完成和无 cookie 重放。它不声称在所有威胁模型下登录 CSRF 都不可能（例如能够向受害者浏览器写入 cookie 的攻击者不在本控制范围内）。

### 重定向允许列表 {#redirect-allowlist}

重定向目标的 **origin** 必须出现在服务端允许列表中，该列表来自服务器已信任的 origin 配置——没有单独的 OAuth 重定向设置：

- `OXO_FLOW_ALLOWED_ORIGINS`（逗号分隔），或未设置时的内置 localhost origin——与 CORS 层使用同一列表；
- 服务器配置的 `OXO_FLOW_OAUTH_REDIRECT_URI` 的 origin，或未设置时绑定端口默认回退值的 origin，每个可用部署都需要它；
- 设置 `OXO_FLOW_PUBLIC_URL` 时其声明的 origin（反向代理部署）。

路径不受约束——提供商注册的回调 URI 固定路径，而阻止精心构造的授权请求把授权码发送到另一主机的是 origin。列表外目标在授权时返回 `400 {code:"OAUTH_REDIRECT_NOT_ALLOWED"}`，若签发与回调之间配置变化，回调时再次拒绝（纵深防御）。

本地用户记录按提供商身份幂等：规范用户行以命名空间 id `oauth:{provider}:{provider_user_id}`（例如 ORCID iD）为键，因此再次登录复用同一行。显示名称在提供商账户间**不**唯一——两个 ORCID 账户可以同名——因此显示名称已被占用时，行以从唯一提供商 id 派生的回退用户名（`{provider}:{provider_user_id}`）持久化；登录仍成功，会话始终解析到真实用户行。未初始化存储后端时回调返回 `503 {code:"DB_ERROR"}`；用户行或会话写入失败时返回 `500 {code:"DB_ERROR"}`。两种情况下都绝不会签发一个会在后续每个请求上失败关闭的会话（见[数据库错误](#database-errors)）。

---

## 协作（阶段 3） {#collaboration-phase-3}

```
POST /api/pipelines/{id}/fork    # Fork into workspace (owner = session user)
POST /api/pipelines/{id}/share   # Share (link/public only; URL follows the actual transport)
POST /api/pipelines/import       # Import from oxo+http(s):// share URL
GET  /api/share/{token}          # PUBLIC landing payload (no session required)
```
`GET /api/share/{token}` 为共享落地页提供数据：流水线身份、DAG 规则顺序、TOML、所有者、过期时间和最近终态运行——令牌本身就是授权。过期链接返回 `410`。读取所有者或最近终态运行时的存储错误返回 `500 DB_ERROR`（`owner: null` / `recent_run: null` 表示行确实不存在，而非读取失败）；源流水线缺失返回 `404`。

`POST .../share` 签发的共享 URL 默认使用 `oxo+http://`（服务器没有原生 TLS），只有 `OXO_FLOW_PUBLIC_URL` 声明公开 HTTPS origin 时才使用 `oxo+https://`；导入端点接受两种方案。覆盖值若自带挂载路径（例如子路径代理后的 `https://flows.example.com/oxo-flow`），会替换本地 `--base-path` 前缀，而不是追加到它后面。

在 SPA 中，未认证的 `POST /api/pipelines/import` 会重定向到 `/login?reason=share-import&next=%2Fshare%2F<token>`：登录后访客回到来源共享落地页，而不是控制台。仅当 `next` 是同源绝对路径（以 `/` 开头，绝不以 `//` 或 `/\` 开头，不含控制字符或协议）时才启用；其他值一律丢弃，登录后落在 `/`。

详情见[协作](../how-to/collaboration.md)。

### 版本历史 {#version-history}
```
GET  /api/pipelines/{id}/revisions        # Snapshot list (newest first, ≤ 50)
GET  /api/pipelines/{id}/revisions/{rev}  # One snapshot's full TOML
POST /api/pipelines/{id}/rollback         # {"revision_id": ...} — restore
```
`{rev}` 是快照的 **UUID**（修订列表中的 `id`），不是序号——`GET /api/pipelines/{id}/revisions/1` 返回 `404`，而不是第一个快照。回滚的 `revision_id` 使用同一 UUID。

每次保存/更新都会快照先前内容；回滚也会把当前版本保留为新修订（不丢失任何内容）。

快照插入与流水线写入在同一事务中完成：创建时写入行及初始快照，更新/回滚时写入行及写前快照（加 50 行保留清理），并在一个存储事务中提交。如果快照插入失败，流水线写入回滚，请求失败——成功响应绝不会缺少对应修订行。快照和 compare-and-swap 在 SQLite 与 PostgreSQL 上均运行。（fork/import 使用的既有 `save_pipeline` upsert 不写修订行；fork/import 副本携带 `revision = 1` 且无历史。）

## 运行管理 {#run-administration}

```
POST /api/runs/{id}/clean              # CLI clean on the run's workdir
POST /api/runs/{id}/resume-checkpoint  # CLI resume from .oxo-flow/checkpoint.json
```
`clean` **仅限终态运行，且 Web 界面绝不可覆盖这一限制**：它会删除运行工作目录中工作流声明的输出，而端点以 `--force` 启动 CLI（不加时 `clean` 默认为 dry-run 列表），因此安全守卫由 Web 层自行完成。非终态运行（`queued`、`running`、`paused`）返回 `409 RUN_NOT_TERMINAL`（与 retry 相同的错误码与结构）；终态运行若其工作目录当前被**另一个**活跃运行占用（retry / resume-checkpoint / apply-repair 后继复用前驱的工作目录，因此在该后继活跃期间前驱被拒绝），或被持有工作目录锁的活跃非 Web `oxo-flow` 进程占用，同样返回该 `409`。若启动的 CLI 仍报告工作目录已锁定（某个 `run` 在预检与启动之间取得了锁），该拒绝也会映射为同一个结构化 `409 RUN_NOT_TERMINAL`，而不是带非零 `exit_code` 的 `200`。终态且空闲的运行返回 `200`，并回显 CLI 输出。

`resume-checkpoint` 通过一个**新**运行行原地继续未完成的运行（可选 `{"max_jobs": 2}`；配额计费使用该宽度，省略时为 `1`——见[配额](#quota)）。它启动 CLI 的 `resume`，通过原集群运行记录的 profile，重新连接检查点中记录的调度器作业：等待活跃作业并采纳已验证成功。端点有意不传 `--abandon-jobs`，因此 Web 界面绝不会取消记录的作业；如果记录了未结算作业且没有可用 profile，启动的恢复会失败关闭（该行以 `failed` 结束），而不是重复工作。两者都像其他运行端点一样检查所有权。

## Webhooks {#webhooks}

```
GET /api/webhook   # admin-only outside personal mode — { enabled, url, secret_set, events, signature_scheme }, secret never echoed
PUT /api/webhook   # admin-only outside personal mode — {"enabled": true, "url": "https://...", "secret": "...", "events": [...], "signature_scheme": "..."}
```
运行在终态时向配置的 URL POST 签名载荷。签名方案可配置：

- `hmac-sha256`——RFC 2104 HMAC（`X-OxoFlow-Signature: hmac-sha256=<hex>`）。这是新 Web 服务器行和工作流 `[webhook]` 章节的默认值。
- `sha256-keyed`——固定的 `sha256(secret‖body)` 兼容方案。更新时省略 `signature_scheme` 的既有 Web 服务器行保留此方案；它不是新行的默认值。

未知或非字符串 `signature_scheme` 返回 `400 INVALID_SIGNATURE_SCHEME`，不会被静默转换。PUT 响应和后续 GET 报告实际存储的方案。设置 UI 提供选择，并将旧方案标记为仅兼容。

`events` 是精确订阅：终态运行只 POST 实际到达的事件，因此 `["workflow_completed"]` 在失败运行时保持静默，`["workflow_failed"]` 在成功运行时保持静默。空列表（已保存 `[]`，或逐事件过滤引入前的行）订阅两个终态事件。存储的 `events` 值若不是有效 JSON，会记录警告（`webhook config events JSON is invalid`）并失败关闭——绝不会回退为空列表（那会把投递扩大到两个事件）：在行被修复前投递处于禁用状态，且 `GET` 与 `PUT /api/webhook` 都将这样的行（以及不可读的配置读取）视为未配置，因此此后启用投递需要新的 `secret`（否则返回 `400 WEBHOOK_SECRET_REQUIRED`）。

PUT 验证：`url` 必须可解析为带 host 的绝对 `http://` 或 `https://` URL，否则返回 `400 INVALID_URL`——仅有 `https://` 前缀不再通过。启用投递需要可用的签名密钥：请求中提供 `secret`，或保留先前已存密钥，否则返回 `400 WEBHOOK_SECRET_REQUIRED`——webhook URL 是 Bearer 凭据，未签名投递会让任何知道 URL 的人伪造事件。禁用（`enabled: false`）绝不要求密钥。已存密钥解密失败（例如主密钥已轮换）视为缺失：必须提供新的 `secret` 才允许启用——静默使用空密钥签名会产生可伪造投递。

personal 模式外仅管理员可用——该端点是共享基础设施。

## API 密钥 {#api-keys}

```
POST   /api/auth/keys       # {"name": "ci-bot"} → { id, name, key } (shown once)
GET    /api/auth/keys       # The acting user's key metadata: id, name, created_at, last_used_at (never the key or its hash)
DELETE /api/auth/keys/{id}  # Revoke immediately
```
机器凭据：使用 `X-API-Key: oxo_...` 代替 Bearer 会话。密钥解析到相同的所有权上下文（密钥请求看到的所有内容与其所有者完全相同），以 SHA-256 哈希存储，撤销立即生效。

## 配额 {#quota}

运行按**持久、原子**的逐用户配额准入。限制检查和运行资源预留在存储后端（SQLite/PostgreSQL）中一同提交，因此两个并发 `POST /api/runs` 绝不可能同时通过上限 1；计数器在服务器重启后存活，指向同一数据库的每个服务器实例执行相同数值。超限请求返回 `429 QUOTA_EXCEEDED` 并带违规列表，被拒绝请求绝不插入运行行。

```
GET  /api/quota           # current limits and usage
PUT  /api/quota           # update limits (admin-only; personal mode bypasses admin checks)
```

`PUT /api/quota` 接受 `{ max_concurrent_runs, max_total_threads, max_total_memory_mb, max_runs_per_day }`——四个字段均必填（服务端不应用默认值）。限制通过存储后端持久化（单例行），因此重启后存活并适用于每个实例；无存储运行的服务器上，更新仅在进程内生效。用量在 `GET /api/quota` 可见（`{ enabled, limits: {…}, usage: { active_runs, used_threads, used_memory_mb, runs_today } }`），读取自持久计数器。`runs_today` 是滚动 24 小时窗口，在下次准入时惰性重启（重启不会重置它）。每条终态路径（completed/failed/cancelled）都幂等释放运行预留；运行行已终态或缺失的预留在服务器启动时回收。

**一次运行被计费的资源（峰值并发需求，issue #1720）。** 运行的线程与内存计费按它实际能**同时**消耗的量计算，而不是每条规则声明之和。需求在**有效配置**上计算——与 CLI 相同的预检顺序，且在克隆上执行，请求的配置不会被修改：`[defaults]` 的 `threads` / `memory` 填入每条两者皆未声明的规则，fan-out 构造（`[[pairs]]` / `[[sample_groups]]` / `[[values]]`、scatter、transform、`input_groups`、`output_pattern`、`expand_inputs`）用与 CLI 相同的 `expand_wildcards()` 展开，因此 DAG、峰值和自动宽度反映运行实际执行的**实例**——一条 50 样本规则是 50 个独立实例，而非一条模板规则。在准入时展开会读取磁盘（暂存目录不含数据文件：`input_groups`、`transform.split.glob`，以及 `when` 中的 `file_exists` 等运行期文件原子）、投影的 fan-out 超出引擎组合上限（`MAX_COMBINATIONS`，100 000）、设置了 `when_workdir`、展开失败、残留延迟的 `output_pattern` 消费方（仅在运行时由发现文件实例化），或展开后规则为空时，跳过展开，改为按已应用默认值的模板 DAG 计费。

需求是启动的 CLI 在并发宽度下的并发需求上界：对每条规则，取它自身加上 DAG 中与之不可比（既不依赖它、也不被它依赖）的规则中最大的 `width − 1` 条，按线程数与声明内存（通过 `effective_memory()`）独立计算；所有规则中最大的和即峰值。串行链无论宽度多大都只计单条规则的最大声明；相互独立的规则计最大的 `width` 条；并行分支上的两条重规则在 `width = 2` 时也可能重叠，因而都计入。`width` 是启动的 CLI 真正使用的并发度：请求携带的 `max_jobs`（`n` → `n`，并像 CLI 一样受 `[resource_budget] max_jobs` 封顶；`0` → 与 `run -j 0` 解析出、`dry-run` 打印的相同自动宽度，由展开后的 DAG 与主机 cgroup 感知的 CPU 数计算，并受 `[resource_budget] max_threads` / `max_jobs` 封顶），创建时省略 `max_jobs` 则为端点的默认 **4**（解析后的默认值，启动的 CLI 本地与远程均以 `-j 4` 运行——见[创建运行](#create-run)）。重试和 apply-repair 启动时不带 `-j`（宽度 1）；`resume-checkpoint` 使用 `max_jobs.unwrap_or(1)`。静态 `when` 门控关闭的规则被排除（与运行计划相同的谓词，包括花括号形式 `{config.<key>}`；`{sample}` 等逐实例占位符绝不会被视为门控关闭）。无法构建 DAG 的工作流回退为全部规则之和。随后计费按本机实际可运行量封顶——cgroup 感知的 CPU 数与内存上限（`detect_system_limits()`）——因为引擎本就会按主机封顶：每条规则声明 `threads = 32`、`memory = "200G"` 的 3 规则串行链计 32 线程（受本机封顶）/ 200 GB，而不是 `96` 线程 / `600 GB`。未封顶的峰值单独保留为运行的声明资源上限（见[声明资源强制](#declared-resource-enforcement)），因此可能比 Web 服务器更大的集群主机仍能收到完整声明。

超限准入返回 `429`，携带全部四个结构化字段：

```json
{
  "code": "QUOTA_EXCEEDED",
  "message": "Quota exceeded: Thread limit would be exceeded: 64+10 > 64 — see /api/quota for limits",
  "detail": "This run is charged 10 threads / 24576 MB (peak concurrent demand at width 4, bounded by this machine's limits: 16 CPUs, 65536 MB memory).",
  "suggestion": "Raise the per-user quota (admin: PUT /api/quota) or lower the run's max_jobs / declared threads, or wait for an active run to finish."
}
```

`detail` 说明被计费的数值、计算峰值时采用的宽度，以及计费所依据的本机检测上限（内存未知的主机显示 `memory unknown`），Web 编辑器会把整个错误显示为编辑器顶部的可关闭提示条（见[在 Web 画布上构建工作流](../how-to/web-editor.md#validation-dry-run-run)）。

### 声明资源强制 {#declared-resource-enforcement}

声明资源不仅计数，还会强制执行：

- **内存，Linux 本地运行：** 工作流声明内存时（`[rules.resources] memory` 或已弃用的逐规则 `memory`），执行器按运行的**峰值并发声明内存**对启动的 CLI 和每个规则子进程安装 `RLIMIT_DATA`——即[配额](#quota)中描述的峰值并发需求，不受 Web 主机封顶（issue #1720）——并设 512 MB 下限以便引擎自身启动。超过上限分配内存的进程会分配失败，规则死亡、运行失败——这是可观察拒绝，而不是建议性超额。上限按原值转发、不按主机封顶，因此声明内存超过本机的规则仍得到完整声明（主机小于声明时由操作系统自身的内存限制兜底）。未声明内存的运行没有可强制的内容。
- **操作者全局 CPU/进程上限（Web 启动路径，Linux）：** 在声明内存上限之外，Web 启动路径可对启动的 CLI（及其整个进程树）安装两个操作者全局 `pre_exec` 限制，通过服务器环境而非工作流配置：

  - `OXO_FLOW_WEB_RLIMIT_CPU_SECS`——`RLIMIT_CPU`，单位为 CPU 秒。
  - `OXO_FLOW_WEB_RLIMIT_NPROC`——`RLIMIT_NPROC`，按真实 uid 的进程上限。

  两者默认未设置，`0`（或任何无法解析的值）表示“不安装”——除非操作者主动启用，否则不改变任何内容，因此拼写错误绝不会静默禁用上限。超过 `RLIMIT_CPU` 的进程会收到 `SIGXCPU`（然后 `SIGKILL`），因此失控规则可观察地失败，而不是钉住服务器核心。`RLIMIT_NPROC` 统计服务器真实 uid 拥有的**每个**进程，而不仅是此运行的进程树——应设为远高于服务器稳态进程数（它是 fork 炸弹后备，不是逐运行配额）。两者仅限 Linux；非 Linux 上安装为 no-op。
- **子进程环境允许列表（本地 Web 启动路径）：** 启动的 CLI 不再继承服务器环境。Web 启动路径复用引擎自己的规则 shell 策略（`apply_rule_env_allowlist`），因此子进程只能看到 `PATH`/`HOME`/`LANG`/`LC_*`、引擎的非敏感配置项（如 `OXO_FLOW_TMPDIR`、`OXO_FLOW_MODULE_CACHE`、`OXO_FLOW_STRICT_PLACEHOLDERS`、`OXO_FLOW_MANIFEST_HASH_MAX_BYTES`、`OXO_FLOW_BIN`）和显式声明的透传名称——绝不会看到 `DATABASE_URL`、`OXO_FLOW_MASTER_KEY`、提供商密钥或 MCP 令牌。透传契约端到端复现：服务器同时转发 `OXO_FLOW_ENV_PASSTHROUGH` 列表和具名变量本身，因此 CLI 子进程的规则 shell 重新准入的值与操作者直接 `oxo-flow run` 看到的完全相同。这与本地执行器早已应用于规则 shell 的策略相同，因此 Web 路径不再是较弱的界面。
- **其他平台：** Darwin 以 `EINVAL` 拒绝 `RLIMIT_DATA`/`RLIMIT_AS` 变更；因此本地上限仍仅为建议性（配额计数器仍适用）。可移植强制的后续跟踪 issue 另述。
- **远程（集群）运行：** 本地进程树 rlimit 无法传到集群主机，因此远程包装器改为将声明上限作为引擎 flags 转发——`--max-memory <MB>` 和 `--max-threads <n>`，仅在工作流声明时发出（`0`/未设置时远程自动检测，与未声明任何内容的本地运行完全一致）。转发的是**未封顶的峰值并发需求**（issue #1720）：绝不按 Web 主机的机器规格封顶，也绝不低于单条最大规则的声明（集群主机可能比 Web 服务器更大）。在集群主机上，它们驱动引擎调度器 `ResourcePool` 和 `check_budget_feasibility` 门禁，因此需求超过声明峰值的规则在调度前硬失败。机制与本地 Linux 运行不同（rlimit 对调度器预算），但两者限制相同的声明峰值；远程路径还应用线程上限，而本地 Web 路径不应用（引擎在本地自动检测）。

### 租户隔离与运行沙箱 {#tenant-isolation-and-the-run-sandbox}

将目录限制在逐用户工作区并不是 OS 边界：没有内核帮助时，租户编写的规则 shell 可以打开*服务器账户*能打开的任何路径。`OXO_FLOW_WEB_SANDBOX=landlock`（Linux 5.13+）在 Web 启动路径的 `pre_exec` hook 中安装内核 **Landlock** 规则，因此 `oxo-flow` CLI——以及它启动、通过继承受约束的每条规则 shell——都由内核本身限制，与 uid 无关。授权集合为：

- **读取+执行：** `/usr`、`/bin`、`/sbin`、`/lib`、`/lib32`、`/lib64`（系统二进制、动态库、语言环境数据）、解析后的引擎二进制及其父目录，加 `OXO_FLOW_SANDBOX_READ_PATHS`（操作者数据/工具树）。
- **读取+写入+创建：** 运行工作目录、运行临时目录（`OXO_FLOW_TMPDIR`，每次运行默认 `<workdir>/.oxo-flow/tmp`）、操作者设置时的 `OXO_FLOW_MODULE_CACHE` / `OXO_FLOW_ENV_STORE`、引擎环境创建锁目录（`$HOME/.oxo-flow/locks`）和 `OXO_FLOW_SANDBOX_WRITE_PATHS`。授权树在服务器账户的运行间共享——授权的是数据树，绝不是另一租户的工作区。
- **其他一切拒绝：** `/proc`（因此无法通过 `/proc/<pid>/environ` 重新读取服务器自身环境——仅环境允许列表无法抵御此绕过）、`/sys`、`/etc`、服务器 `$HOME`、工作区根目录和其他租户工作目录。`truncate(2)` 和设备 ioctl 也受处理，因此两者都不是绕过。唯一授权的设备文件是每个进程所需的最小集合——`/dev/null`、`/dev/zero`、`/dev/urandom`、`/dev/random`（读取+写入，作为单独文件）；`/dev` 其余部分保持拒绝。沙箱启动还会预先创建运行临时目录，并在无 rc/profile 文件的情况下运行规则 shell（`--noprofile --norc`），使被拒绝的 `$HOME`/`/etc` 不会破坏普通 shell 启动。
- **网络（内核 6.7+，Landlock ABI v4）：** TCP `bind`/`connect` 被直接拒绝（`OXO_FLOW_WEB_SANDBOX_NET=require` 在过旧、无法拒绝 TCP 的内核上使启动失败；`deny`——默认——警告后仅以文件系统模式继续）。内核 6.10+/6.12+（ABI v5/v6）还处理抽象 UNIX socket 和跨进程信号范围，因此沙箱运行不能向服务器或同级运行发送信号。

该机制**失败关闭**：请求的沙箱无法兑现时（内核无 Landlock、相对授权路径、无法解析的配置值、ABI < 4 内核上的 `require` 模式，或会被 `no_new_privs` 破坏的旧 `sudo` 载荷），拒绝启动并以精确原因将运行标记为失败——绝不会静默无沙箱运行。沙箱还注入 `OXO_FLOW_TMPDIR`（逐运行临时目录），并在服务器解析出绝对引擎二进制路径时注入 `OXO_FLOW_BIN`，因为沙箱内 `/proc/self/exe` 被拒绝，引擎的修复验证重跑通过 `OXO_FLOW_BIN` 解析其二进制。

**逐维度：已强制与残余**（对抗测试套件 `crates/oxo-flow-web/tests/rb01_sandbox_adversarial.rs` 通过真实启动路径证明已强制行，并以未沙箱控制运行证明每个探测都能捕获回归）：

| 维度 | 强制机制 | 生效条件 |
|---|---|---|
| 环境/凭据 | `apply_rule_env_allowlist` | 始终，所有平台 |
| CPU | `RLIMIT_CPU`（`OXO_FLOW_WEB_RLIMIT_CPU_SECS`） | Linux，已设置配置项 |
| 内存 | `RLIMIT_DATA`（声明的 `[rules.resources] memory`） | Linux，工作流声明内存 |
| 进程数 | `RLIMIT_NPROC`（`OXO_FLOW_WEB_RLIMIT_NPROC`） | Linux，已设置配置项 |
| 文件系统可达性 | Landlock 规则（`OXO_FLOW_WEB_SANDBOX=landlock`） | Linux 5.13+，启用沙箱 |
| TCP 网络 | Landlock handled-net，拒绝所有 TCP | 内核 6.7+，启用沙箱 |
| 向外部进程发信号 / 抽象 UNIX socket | Landlock 范围限制 | 内核 6.10+/6.12+，启用沙箱 |
| 运行内 uid | 用户命名空间（`OXO_FLOW_WEB_ISOLATION=userns`） | Linux，主机允许非特权 userns，启用模式 |
| 主机进程可见性（`/proc`） | PID 命名空间 + 私有 `/proc` | 同上 |
| 运行 → 主机 / 跨租户信号 | PID 命名空间边界（`userns`）；DAC uid 检查（`cgroupv2-uid`） | 按模式 |
| 整棵进程树的取消/SIGTERM 拆除 | 进程组杀死 + `unshare --kill-child=SIGTERM` | `userns` |
| 逐运行专用 uid | 数字 uid 池（`OXO_FLOW_WEB_ISOLATION=cgroupv2-uid`） | Linux，root 服务器，启用模式 |
| 内存计费分区 | 逐运行 cgroup `memory.max` + OOM 隔离 | 同上 |
| 逐租户进程预算 | cgroup `pids.max` + 逐 uid `RLIMIT_NPROC` | 同上（已设置配置项） |
| 跨租户工作目录读取 | 工作目录 `0700` + 不同 uid | 同上 |
| 逐运行临时目录/home（关闭 `/tmp` 共享） | 工作目录内 `HOME`/`TMPDIR` | 同上 |

未强制项（残余，诚实清单）：沙箱**关闭**时（默认），文件系统/网络各行均不适用——今天行为不变；非 Linux 平台无沙箱（请求模式会失败关闭）；UDP 和 ICMP 在 6.x 内核上不属于 Landlock ABI；没有 `OXO_FLOW_WEB_ISOLATION=userns` 时没有 PID 命名空间（运行共享内核进程表——`/proc` 拒绝只能缓解，不能消除）；已打开的继承文件描述符（执行日志句柄）仍可写；授权的 `OXO_FLOW_MODULE_CACHE`/`OXO_FLOW_ENV_STORE`/写入路径是所有运行间共享的同 uid 通道；基于 git 的远程 `[[include]]` 需要设置 `OXO_FLOW_MODULE_CACHE`，且仍可能无法读取操作者的 `~/.gitconfig`（vendored include 才是沙箱模式）；通过专用 OS 账户（`sudo` 前缀启动）实现逐运行 uid 隔离和逐租户容器仍是部署模式，而不是已强制功能（可选 `cgroupv2-uid` 原型现在从保留池租赁逐运行 uid——见其章节和残余）。远程（集群）运行在集群主机上执行，受集群自身控制，不在此边界内。

### 逐运行用户+PID 命名空间隔离 {#per-run-user-pid-namespace-isolation}

`OXO_FLOW_WEB_ISOLATION` 为**本地**Web 启动运行增加独立、可选的边界：

- 未设置、空或 `off`——禁用（默认；行为不变）；
- `userns`——CLI 通过 `unshare --user --map-root-user --pid --fork --mount-proc --kill-child=SIGTERM -- …` 启动。服务器 uid 在命名空间内映射为 uid 0，因此在运行工作目录创建的文件（检查点、日志、输出）在外部仍保持服务器 uid，所有权不变。CLI 成为新 PID 命名空间的 PID 1，回收其规则 shell，并看到私有 `/proc`；主机进程和其他租户运行不可见，运行不能向它们或任何主机进程发送信号。该边界是**单向的**：主机侧信号仍有效——祖先 PID 命名空间可以向每个后代发送信号，取消正是这样到达命名空间。`.exit-code` 包装器保留：`unshare` 以 CLI 状态退出，因此运行结果与以前完全一样记录；
- `cgroupv2-uid`——[逐运行 cgroup + uid 组合](#per-run-cgroup-uid-composition-prototype)所述的 cgroup v2 + 逐运行 uid 组合（Linux、root 服务器；由构造上与 `userns` 互斥——一个值选择一种模式）；
- 任何其他值（包括无法识别的字符串）——配置错误，会**使启动失败**（拼写错误绝不会静默禁用请求的隔离）。

**失败关闭的可用性。** 使用前以精确包装器 argv（`… --kill-child=SIGTERM -- true`，与运行相同形状）按服务器 uid 探测模式；成功探测在服务器进程生命周期内缓存，失败探测在下次启动时重试（暂时故障不能在重启前禁用模式）。请求但不可用的模式会拒绝启动，并以结构化原因指出主机前提——绝不会降级为未隔离运行。主机要求：

- 启用非特权用户命名空间（`kernel.unprivileged_userns_clone=1`）；
- Ubuntu 24.04 上，AppArmor profile 向服务器二进制授予 `userns,`（或 `kernel.apparmor_restrict_unprivileged_userns=0`；放宽 sysctl 是主机级决策，服务器不会代为执行）；
- 安装 util-linux `unshare`。

**组合。** `RLIMIT_DATA`/`RLIMIT_CPU`/`RLIMIT_NPROC` 安装在包装器上，并由 `unshare`、CLI 和每条规则 shell 继承。`userns` 和 `OXO_FLOW_WEB_SANDBOX=landlock` **互斥**（失败关闭）。这在 tx-ubuntu 上已测量（Landlock ABI 4、util-linux 2.39.3）：授予 `/proc/self/{uid_map,gid_map,setgroups}`——作为文件规则或 `/proc/self` 上的规则——都不能让 `unshare` 初始化；打开 map 返回 `EACCES`。使用 `--fork` 时 util-linux 克隆，子进程写入自己的动态 `/proc/<pid>/uid_map`，这是 exec 前静态规则无法命名的 inode；不使用 fork 的自映射形式在 exec 后也被拒绝。只有授予主机 `/proc` 才能覆盖它，但这会重新暴露每个进程——正是两种模式要防止的泄露。一次只运行一种模式。

**取消。** 监督器的进程组 SIGTERM **直接**到达 `sh`、`unshare` 和命名空间 init——正是直接信号给了捕获 SIGTERM 的 CLI 优雅关闭窗口（util-linux `unshare` 等待子进程时忽略 SIGINT/SIGTERM，也不转发）。`--kill-child=SIGTERM` 是**后备**：只在 `unshare` 父进程自身终止时（SIGKILL、崩溃）触发，此时它向 init 发信号。忽略 SIGTERM 的 init（PID 1 在没有 handler 时忽略可捕获信号）由现有 5 秒 SIGKILL 升级覆盖，之后内核拆除命名空间。SIGKILL 和 SIGSTOP——最终杀死与暂停/恢复——是仅内核信号，直接投递给 init。对抗测试套件 `crates/oxo-flow-web/tests/rb01_userns_adversarial.rs` 断言优雅的仅 SIGTERM 拆除（未发送 SIGKILL，在升级窗口内完成）以及取消的真实运行不在命名空间中留下进程。

**残余（不声称已覆盖）：**

- 映射为单 uid：内部 root、外部服务器 uid。逐运行专用 uid 需要 subordinate ID 范围，不在范围内；
- `RLIMIT_NPROC` 按真实 uid 计账，不按命名空间分区——命名空间不会给每个租户独立进程预算（同 uid 租户造成的 PID 耗尽仍是共享资源）；
- UDP/ICMP 和一般网络不受命名空间限制；
- 文件系统可达性**不**受命名空间限制——运行不得读取主机路径时请使用 Landlock 模式（一次一种）；
- 主机可能禁用非特权用户命名空间；此时模式以具名补救措施失败关闭；
- **仅本地：** 集群/远程运行在另一主机执行，不受覆盖（适用远程主机自身控制）。

### 逐运行 cgroup + uid 组合（原型） {#per-run-cgroup-uid-composition-prototype}

`OXO_FLOW_WEB_ISOLATION=cgroupv2-uid` 是第三种模式（issue #1520 OPT-20，**原型**，等待安全审查）：不使用命名空间，而是组合**逐运行 cgroup v2**、**逐运行专用 uid**和**工作目录/tmpdir 限制**。它在明确的特权契约下封堵上述两种模式留下的维度——内存计费分区、逐运行进程预算和跨租户 WORKDIR 分离。

**运行如何隔离。** 服务器（以 root 运行）从 `OXO_FLOW_RUN_UID_POOL` 租赁数字 uid（如 `24000-24015`），创建 cgroup `<OXO_FLOW_CGROUP_ROOT>/<run-id>`，在主机提供控制器时设置 `memory.max`（运行声明内存，否则 `OXO_FLOW_CGROUP_MEMORY_MAX`，否则无限）、`pids.max`（`OXO_FLOW_CGROUP_PIDS_MAX`，否则 `OXO_FLOW_WEB_RLIMIT_NPROC` 的值）和 `cpu.max`（`OXO_FLOW_CGROUP_CPU_MAX`），将运行工作目录 chown 给运行 uid 并设为 `0700`，并在其中创建逐运行 `HOME`（`<workdir>/.run-home`）和临时目录（`<workdir>/.run-tmp`，导出为 `TMPDIR`/`TMP`/`TEMP`）。启动时用以下命令包装 CLI：

```
setpriv --reuid <uid> --regid <gid> --clear-groups -- <oxo-bin> <args…>
```

并增加 `pre_exec` hook：子进程此时仍为有特权的服务器 uid，在 `setpriv` 切换之前、首次 exec 之前将自己的 pid 写入 `<cgroup>/cgroup.procs`，使 CLI 和每个后代都诞生在 cgroup 内（此处非 root 自迁移**不可能**：验证主机实测显示，内核检查迁出时源 cgroup 的文件权限，从 systemd session scope 启动的运行会得到 EACCES；hook 形式也无竞态——没有 fork 能落在 cgroup 外——并且失败关闭：迁移失败会拒绝启动）。`.exit-code` 包装器、环境允许列表和 rlimits 不变（`setpriv` exec CLI，保持 pid 链）。

**所声称的内容**（每个维度均由双租户对抗测试套件 `crates/oxo-flow-web/tests/rb01_cgroup_uid_adversarial.rs` 通过真实启动路径证明，并以关闭隔离的控制运行证明每个探测都会泄露）：

- **逐运行专用 uid：** 两个并发租户持有不同真实 uid，均非 root 或服务器 uid；
- **内存计费分区：** 租户在 `memory.max` 为 32 MiB 时分配 128 MiB，会在自己的 cgroup 内被 OOM 杀死（`memory.events` 记录 `oom_kill`），而并发租户运行不受影响；
- **跨租户工作目录拒绝：** 租户 A 不能列出或读取租户 B 的 WORKDIR（不同 uid 加 `0700` 顶层门禁）。这是工作目录边界，不是通用文件系统限制：运行 uid 保留正常主机 DAC，见下文残余；
- **跨租户信号拒绝：** 对其他租户活跃进程和服务器执行 `kill -0` 被拒绝（内核 uid 检查）；
- **逐运行进程预算：** `RLIMIT_NPROC` 按真实 uid 计数，因此不同运行 uid 使每次**运行**拥有自己的进程预算（cgroup `pids.max` 携带相同数值）；
- **逐运行临时目录/home：** 运行的 `HOME`/`TMPDIR` 位于其受限工作目录内。这**不会**为运行显式指定的路径关闭共享 `/tmp`——所有人可写的 sticky `/tmp` 仍受正常主机 DAC 约束（见残余）；
- **拆除：** 取消（root 可向任何 uid 发信号）杀死进程组，租约守卫排空 cgroup（内核 5.14+ 使用 `cgroup.kill`，回退为逐 pid SIGKILL）、删除它、恢复工作目录所有权，并将 uid 返回池中——只有 cgroup 可验证排空后 uid 才会复用。

**特权契约（失败关闭）。** 服务器必须以 root（euid 0）运行——它创建 cgroups、chown 工作目录并应用 uid。这是租户↔租户边界：服务器本身有特权且受信，运行不是 root。探测在首次启动前验证（成功在进程生命周期内缓存；失败会重试）：`/sys/fs/cgroup` 上的 cgroup v2 统一层级；euid 0；可用 `setpriv`（精确包装器 argv）；可准备的 delegation root（`OXO_FLOW_CGROUP_ROOT`，默认 `/sys/fs/cgroup/oxo-flow`——控制器在父级和根级 `cgroup.subtree_control` 上幂等启用；内核 no-internal-process 规则导致根写入失败时，错误指出 systemd delegation 替代方案）；以及池中每个 uid 都非零且**不是**现有 `/etc/passwd` 账户（基于文件检查）。请求但不可用的模式会以具名补救措施拒绝启动——绝不会静默降级。非 Linux 上该模式像 Landlock 的非 Linux 行为一样，返回结构化拒绝。

**拒绝的组合：** `cgroupv2-uid` + `OXO_FLOW_WEB_SANDBOX=landlock`（不扩展到 cgroupfs 就无法让静态规则允许包装器写 `cgroup.procs`）和 `cgroupv2-uid` + 旧 `sudo` 启动载荷（池 uid 取代 sudo 自己的 uid 转换）。一次运行一种模式。该模式**仅本地**：集群/远程运行适用远程主机自身控制。

**残余（不声称已覆盖）：**

- UDP/ICMP 和一般网络不受限制——cgroup 和 uid 不过滤 socket，Landlock TCP 拒绝仍是独立且互斥的模式；
- uid 池按服务器进程划分：多实例部署需要跨进程租赁（推迟）；服务器崩溃会丢失租约并泄露运行 cgroup 目录（手动移除；启动清理推迟）；
- `RLIMIT_NPROC` 按 uid 分区，但此模式不限制跨 uid 的主机总量；
- 在工作目录外写共享缓存的环境后端（`OXO_FLOW_ENV_STORE`、`OXO_FLOW_MODULE_CACHE`）对运行 uid 被拒绝——除非操作者把这些存储移到逐运行可写位置，否则 conda/pixi/venv 环境创建和 git 固定 include 在此模式下失败；容器后端需要运行 uid 没有的 daemon socket；
- `memory.max` 限制 RAM 计费；除非设置 `OXO_FLOW_CGROUP_SWAP_MAX`，否则 swap 无上限（`0` = 在 `memory.max` 处 hard-OOM；验证主机的 6 GiB swap 使 32 MiB 上限下的 128 MiB 峰值被换出，而不是 OOM 杀死）；
- 文件系统声明仅限于**其他租户的 WORKDIR**。运行 uid 保留正常主机 DAC，仍能读取 DAC 允许的任何内容：其他租户模式为全员/组可读（`0755`/`0644`）的上传原件、可读进程的 `/proc/<pid>/cmdline`、模式/所有权允许时的服务器 SQLite 数据库文件、共享 sticky `/tmp` 文件和主机文件系统其余部分。此模式**不**声称通用文件系统限制（需要内核强制路径拒绝时使用 Landlock 模式，一次一种）；
- 设置/拆除路径拒绝符号链接或非目录工作目录目标，并通过 `O_NOFOLLOW|O_DIRECTORY` 描述符应用所有权（租户预置 `.run-home`/`.run-tmp` 符号链接，或 userns 前驱将整个工作目录替换为符号链接，会拒绝启动，而不是重定向 root chown）；
- 运行**文件**交付端点（单文件下载/预览/Range、CRC 和目录 zip）通过 `symlink_metadata` 遍历原始组件，拒绝任何本身或经过符号链接的请求路径（末端或中间、树内或越界；issue #1621），在每次 `read_dir`、CRC 和交付 open 前立即验证从规范工作目录向下的**完整**组件链（无符号链接中间目录；深度受限），并用 `O_NOFOLLOW` 重新打开每个字节源——活跃规则在门禁与读取之间把规范文件**或**中间目录换成符号链接，也无法交付目标（被换掉的 zip 条目完全跳过）。残余：链检查与后续 syscall 之间的替换是小 TOCTOU 窗口；末端受 `O_NOFOLLOW` 保护；
- 服务端从运行工作目录进行的每次**读取**都拒绝**每个**路径组件上的符号链接（`.exit-code` 包装器也受 noclobber 保护）：日志/状态/诊断/AI/聊天端点、检查点加载器、规则日志 sidecar、解析工作流快照、dry-run 预览和 provenance-verify 预检均使用 `symlink_metadata` + `O_NOFOLLOW` 读取，检查点通过**一个**共享链门禁（workdir → `.oxo-flow` → `checkpoint.json`）读取——租户预置的 `execution.log`、`checkpoint.json`、sidecar 或**中间** `.oxo-flow` 目录符号链接绝不会被运行所有者跟随；
- 服务端写入运行工作目录的每次写入都拒绝末端符号链接：`.exit-code` 包装器在 `set -C` 下写入（noclobber 拒绝已有文件或符号链接），`execution.log` 以 `O_NOFOLLOW` 创建/追加，`metrics.jsonl` 经 `symlink_metadata` 门禁后以 `O_NOFOLLOW` 打开，SSE 日志 tailer 以 `O_NOFOLLOW` 读取——这些路径上任一租户预置符号链接都会被拒绝，绝不跟随；
- 运行创建的文件在拆除后保留运行 uid（`ls` 中显示数字；服务器以 root 管理它们）；
- 已打开的继承文件描述符（执行日志句柄）仍可被运行写入；
- uid 池没有 `/etc/passwd` 条目（工具显示数字所有者）；冲突检查不咨询非文件 NSS 后端；
- **主机假设：** 需要 `fs.protected_hardlinks=1`（主流发行版默认），防止租户在工作目录内创建指向其不拥有文件的硬链接；引擎拒绝符号链接的读写不覆盖主机允许租户创建的硬链接受害者。

## 集群连接与远程执行 {#cluster-connections-remote-execution}

```
GET    /api/clusters                  # configured SSH connections
POST   /api/clusters                  # upsert (admin-only outside personal mode)
DELETE /api/clusters/{id}
POST   /api/clusters/{id}/probe       # SSH connectivity + scheduler detection (admin-only outside personal mode)
```
已存 `ssh_key` 是密钥：任何响应都绝不返回它（包括 upsert 回显）——客户端只看到 `ssh_key_set: true | false`。设置 `OXO_FLOW_MASTER_KEY` 时，密钥在静态存储中用与 AI 提供商密钥相同的 AES-256-GCM 方案封装；没有它时，数据库保存明文兼容模式行。

`ssh_key` 接受**路径或密钥内容**：内容会写入私有 `0600` 临时文件供 SSH 调用，因此两种形式都可用。在 `POST /api/clusters`（按 `id` upsert）上，省略 `ssh_key`（或发送空/空白值）会**保留已存的密钥**——客户端永远看不到已存密钥，因此空字段表示“不变”——发送新值则会替换它。要移除已存密钥，发送 `clear_ssh_key: true`（默认 `false`），它会无条件清除；同时发送 `clear_ssh_key: true` 与非空 `ssh_key` 会以 `400 INVALID_CLUSTER` 拒绝。upsert 回显通过 `ssh_key_set` 报告已存状态。`ssh_host` 和 `ssh_user` 包含空白、以 `-` 开头或包含 `@`、`#`、`=` 时以 `400 INVALID_CLUSTER` 拒绝（`ssh_host`、`ssh_user` 和 `remote_dir` 都会拒绝 shell 元字符和控制字符）；`remote_dir` 可以包含空格。ssh 目标参数位于 `--` 之后，因此旧存的以 `-` 开头的主机名绝不会被当作 ssh 选项解析。来自 ssh 的探测失败统一报告通用消息 `"Could not reach cluster scheduler"`（会暴露主机名和密钥路径的原始 ssh 诊断只留在服务器日志中）；只有本地 `ssh` 二进制缺失才原样显示为 `failed to run ssh: ...`，超过期限的探测返回 `"SSH probe timed out"`。

`POST /api/runs` 接受 `cluster_id`：运行随后把工作目录暂存到远程主机（通过 stdio 传输 tar——不用 rsync），以分离方式启动（通过 `setsid` 使用独立 session，回退为 `nohup`），使启动调用在工作流继续运行时返回，并在完成时拉回结果，使所有下游端点（日志、文件、报告）无需改变即可工作。拉回的流通过引擎的验证归档读取器解压：绝对/`..` 成员路径以及绝对或含任何 `..` 组件的链接目标按名称拒绝，每个成员都在磁盘上验证，并且必须存在 `execution.log`、`.exit-code`，以及在结果树**之后**打包的逐运行完成记录——截断流不能携带该记录。如果拉取失败，运行**不会**终结为成功——它被标记为失败并记录拉取错误，运行行写入 `artifacts_incomplete`（见[运行详情](#run-detail)），因为下游端点读取的本地工作目录可能缺失或陈旧。

每次 SSH 调用都有整体墙钟期限，而不仅是 TCP 连接超时（`ConnectTimeout=8`，外加 `ServerAliveInterval=15` / `ServerAliveCountMax=2` 保活）：集群探测期限 30 秒（超时返回 `ok: false, error: "SSH probe timed out"`），单条远程命令（启动、轮询、取消）60 秒，暂存 300 秒，结果拉取 600 秒。超时会杀死 ssh 子进程；超时的轮询计为一次轮询错误，超时的启动/暂存/拉取走既有失败路径。只有在本地重新验证声明输出后，拉回运行才终结为成功：传输完整后，服务器加载运行的解析快照工作流，按远程 CLI 的相同方式展开通配符，并通过引擎的唯一输出存在性判定器（`rule_outputs_exist_with_patterns`，因此具体覆盖 `{sample}` / `[[values]]` fan-out 和 `output_pattern` 规则）检查每条**完成**规则的每个声明输出。完成规则的声明输出在拉回树中缺失时，运行通过与损坏拉取相同的路径失败——它被标记为失败，运行行写入 `artifacts_incomplete` 并指出规则和缺失路径——因此远程引擎的退出码 0 不再是唯一契约。

工作流或检查点无法解析时，会跳过重新检查，而不是使合法运行失败。取消会杀死包装器记录的进程组，因此远程 CLI 和规则子进程会停止，而不是成为孤儿。启动调用报告失败（非零 ssh 退出或传输错误）时，视为“分离的包装器可能仍在运行”：服务器会在运行行进入终态前尽力发出同一远程取消，避免重试与同一远程目录中仍在运行的包装器冲突。见[在集群上运行](../how-to/run-on-cluster.md)。

---

## HPC {#hpc}

```
GET /api/hpc
```
返回调度器状态（SLURM、PBS/Torque、LSF、SGE）、可用队列和节点数。节点按名称去重（SLURM 对节点所属的每个分区各列一次）。如果阻塞式状态探测失败（任务 panic 或被取消），该路由返回 `500 HPC_STATUS_FAILED` 并记录失败——绝不会返回默认的 `200` 快照。只有服务器以 `hpc` 模式运行时才挂载此路由，生成的 OpenAPI 文档也只在该模式下宣传它。

---

## DAG 编辑 {#dag-editing}

```
POST /api/pipeline/{id}/command   # Apply an edit command (add/remove rule, connect, ...)
POST /api/pipeline/{id}/undo      # Revert the last edit (JSON body: {"toml_content": ...})
POST /api/pipeline/{id}/redo      # Re-apply the last undone edit (JSON body: {"toml_content": ...})
```

`undo`/`redo` 需要携带调用方当前 TOML 的 JSON 请求体；只有记录的转换与该状态精确匹配时才应用。

**范围、上限和生命周期。**

- **范围**——历史以当前身份**和**流水线 id 为键。身份与其他流水线处理器解析的 `users.id` 相同（已认证会话/API 密钥用户；personal 模式为 `default` 伪用户）。两个用户编辑同一流水线 id 时拥有独立栈，不能看到或撤销对方的编辑。
- **上限**——每个栈最多 `MAX_EDIT_HISTORY_DEPTH`（50）个转换，溢出时丢弃最旧项。进程内最多保留 `MAX_EDIT_HISTORY_PIPELINES`（256）个栈；为新身份/流水线对记录编辑会淘汰最近最少使用的栈。
- **生命周期**——历史仅在内存中。服务器重启会清空所有栈，之后 `undo`/`redo` 以 HTTP `409` 和代码 `EDIT_HISTORY_UNAVAILABLE` 失败关闭（建议重新应用变更），而不是静默 no-op 或猜测撤销目标。当客户端提交的 TOML 不是已记录的历史 tip 时，请求以 HTTP `409` 和 `EDIT_HISTORY_STALE` 拒绝；`404 NO_UNDO` / `NO_REDO` 表示历史存在但该方向已耗尽。

完整命令参考见 [DAG 编辑 API](dag-edit-api.md)。

---

## GA4GH WES 1.1.0 界面 {#ga4gh-wes-110-surface}

服务器在 `/ga4gh/wes/v1/...` 下挂载全部八项 GA4GH Workflow Execution Service 1.1.0 操作：`GetServiceInfo`、`ListRuns`、`RunWorkflow`（multipart 表单；`workflow_type` 必须为 `OXO-FLOW`——CWL/WDL 文档以结构化 400 拒绝）、`GetRunLog`、`GetRunStatus`、`ListTasks`、`GetTask` 和 `CancelRun`。路由继承本页其他路由的 Bearer/X-API-Key 认证和结构化 `{code, message, detail, suggestion}` 错误封装，通过 WES 提交的运行就是普通 oxo-flow 运行（与 `POST /api/runs` 相同的准入、配额、暂存和 CLI 启动流程）。八项操作均已实现，但此界面绝不记录为“WES-compliant”——不存在官方一致性测试套件，偏差列在 [GA4GH WES 界面](ga4gh-wes.md)，其中还涵盖完整映射契约（状态表、请求映射、日志聚合、任务分页和输出投影）。

---

## 另见 {#see-also}

- [系统架构](architecture.md)——领域驱动模块结构
- [Web 系统架构](web-system-architecture.md)——路由设计和中间件
- [AI 翻译层](ai-translation.md)——AI 集成设计
- [诊断引擎](diagnostics-engine.md)——错误模式库
- [部署模式](../how-to/deploy-modes.md)——Personal/Team/HPC
