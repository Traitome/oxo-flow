# GA4GH WES 1.1.0 服务器界面 {#ga4gh-wes-110-server-surface}





!!! info "中文翻译说明"
    本页由 coding agent 直接依据英文原文逐页翻译；命令、代码、路径和诊断标识符保持不变。如语义存在疑问，请以英文原文为准；欢迎提交术语或译文修正。

    [阅读英文原文](https://traitome.github.io/oxo-flow/latest/reference/ga4gh-wes/)

oxo-flow Web 服务器在规范挂载模板（`basePath` + `apiVersion`，默认 `ga4gh/wes` + `v1`）下暴露 [GA4GH Workflow Execution Service（WES）](https://github.com/ga4gh/workflow-execution-service-schemas) 1.1.0 的全部八项操作。

**这是诚实的 WES 1.1.0 操作实现，而非经认证的“WES 兼容”服务器。** 1.1.0 规范定义七条路径上的八项操作；八项全部实现，每项偏差均记录于下。没有官方一致性测试套件，因此声明恰以本页为限：此处所列操作按描述运行，不声称更多——特别是不发送 `PREEMPTED` 和 `CANCELING`。

| 操作 | 方法与路径 |
| ---------------- | --------------------------------------------------- |
| `GetServiceInfo` | `GET /ga4gh/wes/v1/service-info` |
| `ListRuns` | `GET /ga4gh/wes/v1/runs` |
| `RunWorkflow` | `POST /ga4gh/wes/v1/runs` |
| `GetRunLog` | `GET /ga4gh/wes/v1/runs/{run_id}` |
| `GetRunStatus` | `GET /ga4gh/wes/v1/runs/{run_id}/status` |
| `ListTasks` | `GET /ga4gh/wes/v1/runs/{run_id}/tasks` |
| `GetTask` | `GET /ga4gh/wes/v1/runs/{run_id}/tasks/{task_id}` |
| `CancelRun` | `POST /ga4gh/wes/v1/runs/{run_id}/cancel` |

## 认证与错误 {#authentication-and-errors}

WES 路由非公开，与 `/api/runs` 家族采用相同认证：`team`/`hpc` 模式下使用会话 bearer token（`Authorization: Bearer …`）或 `X-API-Key` 头（personal 模式无认证）。未认证和被拒绝请求返回项目统一结构化信封，而非规范可选 `ErrorResponse`：

```json
{
  "code": "AUTH_REQUIRED",
  "message": "Authentication required in team/hpc mode",
  "detail": null,
  "suggestion": "Login at POST /api/auth/login to obtain a session token"
}
```

每个 WES 错误均用 `{code, message, detail, suggestion}` 形状——这是相对于 WES Schema `{msg, status_code}` 的文档化偏差，以便全服务器共用一套错误契约。所有权适用：非管理员仅见自己的运行；外部或未知运行 ID 返回 `404`，不提供存在性预言机。

`POST /ga4gh/wes/v1/runs` 和 `POST …/cancel` 另需至少 `user` 角色（viewer 只读）；未初始化存储后端时，八项操作均返回 `503 {"code": "RUNS_REQUIRE_STORAGE_BACKEND"}`——与 `/api/runs` 界面相同门禁。

## 线上格式（属性大小写） {#wire-format-property-casing}

1.1.0 Schema 属性名是字面 JSON 线上名称，采用 SNAKE_CASE——`run_id`、`start_time`、`end_time`、`exit_code`、`system_logs`、`next_page_token`、`task_logs`、`task_logs_url`、`outputs`，以及必需的 `service-info` 字段 `workflow_type_versions`、`supported_wes_versions`、`supported_filesystem_protocols`、`workflow_engine_versions`、`default_workflow_engine_parameters`、`system_state_counts`、`auth_instructions_url`。`TaskLog` 同样使用规范 `id`、`name`、`cmd` 拼写（省略 `tes_uri`——见[任务](#tasks-listtasks-gettask)）。此界面严格遵循规范（固定测试断言序列化键，包括无 camelCase 别名）。三点明确说明：

- `documentationUrl`（含 `organization`、`type`、`version`）来自 `ServiceInfo` 继承的 GA4GH DISCOVERY 基础 Schema（`Service`，service-info 1.0.0），该基础使用 camelCase——这是此界面唯一 camelCase 名称，按基础定义保留。
- 运行列表页 `total_runs` 为超规范扩展：1.1.0 `RunListResponse` 仅定义 `runs` 和 `next_page_token`，规范客户端忽略未知属性。
- `TaskLog` 上 `state` 为超规范扩展：1.1.0 `TaskLog` Schema 无状态（它是任务日志而非状态；见[任务](#tasks-listtasks-gettask)）。属于附加字段，规范客户端可忽略。

## 状态映射 {#state-mapping}

引擎运行状态通过一个全函数（`oxo-flow-web` 的 `domains::ga4gh::service::wes_state`）映射到 WES `State` 枚举，针对核心枚举每个变体做单元测试：

| 核心 `RunStatus` | WES `State` | oxo-flow 中含义 |
| ---------------- | ---------------- | ----------------------------------------- |
| `queued` | `QUEUED` | 行已持久化，CLI 尚未派发 |
| `running` | `RUNNING` | 生成的 CLI 正在执行 |
| `paused` | `PAUSED` | 经暂停控制挂起 |
| `completed` | `COMPLETE` | CLI 退出 0 |
| `failed` | `EXECUTOR_ERROR` | 规则失败 / CLI 非零退出 |
| `cancelled` | `CANCELED` | 经取消控制取消 |

规则通过第二个全函数（`domains::ga4gh::service::wes_state_for_node`）映射到同一枚举，针对每个 `NodeStatus` 变体做单元测试。Web `Skipped` 桶**不是**成功：它既含 `when` 门控规则，也含快速中止连带结果，因此任务投影依据检查点证据解析（`task_state_with_evidence`，与 SPA 派生共享 `checkpoint_status::skip_class`），而非盲目映射：

| `NodeStatus` | WES `State` | oxo-flow 中含义 |
| -------------------- | ------------------------------- | ---------------------------------------------------------- |
| `pending` | `QUEUED` | 已记录未启动（集群提交占位） |
| `running` | `RUNNING` | 规则进程正在执行 |
| `success` | `COMPLETE` | 规则退出 0（含最新的 resume 复用） |
| `failed` | `EXECUTOR_ERROR` | 规则失败或超时 |
| `cancelled` | `CANCELED` | 规则被运行取消杀死 |
| `skipped` | `UNKNOWN` / `SYSTEM_ERROR` | `when` 门控（UNKNOWN）或快速中止连带（`SYSTEM_ERROR`） |

真正最新的恢复完成派生 `Success`（非 `Skipped`），因此为 `COMPLETE` 且无注记。`when` 门控任务报告 `UNKNOWN`（WES 无 `SKIPPED`，`COMPLETE` 和 `EXECUTOR_ERROR` 均不真实），中止连带报告 `SYSTEM_ERROR`；两者均添加 `system_logs` 注记，中止注记原样携带引擎记录的 `skip_reason`。

检查点状态集未覆盖的已记录尝试——运行行已暂停或终态后遗留的在途条目，或不一致检查点——渲染该尝试自身结果（`failed`/`timed_out` → `EXECUTOR_ERROR`，`success` → `COMPLETE`，`cancelled` → `CANCELED`），绝不声称实时状态，也绝不从陈旧记录声称 `RUNNING`。

十一个规范值中，有五个**绝不**由引擎自身产生的 RUN 状态发送：

- `UNKNOWN`——仅用于此服务器版本不认识的运行状态字符串，或检查点自身状态集未覆盖的任务记录（前向兼容/不一致回答；六个规范运行字符串和每个已覆盖任务均不产生）。
- `INITIALIZING`——此界面引擎无单独分配/准备阶段；已派发运行即 `RUNNING`。
- `SYSTEM_ERROR`——系统级失败（生成失败、磁盘防护中止）呈现为 `failed`，故为 `EXECUTOR_ERROR`。
- `CANCELING`——取消以单次终态写入持久化；此 API 无可观察的取消进行中状态。
- `PREEMPTED`——引擎不会抢占运行。

暂停运行发送 `PAUSED`（`paused` 行状态）。任务绝不为 `PAUSED`：引擎无逐规则暂停状态，因此逐任务映射绝不产生。任务级 `SYSTEM_ERROR` 仅用于快速中止连带——自行失败的规则为 `EXECUTOR_ERROR`。

## 提交运行（`POST /ga4gh/wes/v1/runs`） {#submitting-a-run-post-ga4ghwesv1runs}

请求为规范 `multipart/form-data` 表单。接受的映射：

- `workflow_type`——**必需**，必须为 `OXO-FLOW`（不区分大小写）。规范文本允许“此 WES 实例支持的另一替代”，因此声明母语符合规范，无需支持 CWL 或 WDL。**任何其他值——包括 `CWL` 和 `WDL`——均拒绝**，返回 `400 UNSUPPORTED_WORKFLOW_TYPE` 并指明：oxo-flow 不导入外部工作流语言（见 [LIMITATIONS](https://github.com/Traitome/oxo-flow/blob/main/LIMITATIONS.md)）。
- `workflow_type_version`——**必需**，必须为 `1`（`.oxoflow` 格式版本，`oxoflow-v1` schema）。其他值返回 `400 UNSUPPORTED_WORKFLOW_TYPE_VERSION`。
- `workflow_url`——**必需**。须以文件名引用 `workflow_attachment` 部分（接受可选 `file://` 前缀）。外部 URL（`http(s)://`、`s3://`、`gs://`、`sftp://`）以 `400 UNSUPPORTED_WORKFLOW_URL` 拒绝：服务器绝不代表调用方抓取远程文档（SSRF 界面）。无法解析的引用返回 `400 WORKFLOW_URL_UNRESOLVED`，列出附件文件名。
- `workflow_params`——**必需**（空对象 `{}` 有效）。解释为工作流 `[config]` 参数化：每个顶层键成为 `KEY=VALUE` 配置覆盖，经 CLI 预检同一助手应用。值必须为标量（字符串、数字、布尔）；嵌套对象、数组和 `null` 以 `400 INVALID_WORKFLOW_PARAM` 拒绝而非展平——展平猜测可能静默改变声明 `[config]` 值类型。覆盖验证与 SPA `config_overrides` 完全相同（未知键在 CLI 内警告；声明键的值无效则硬失败）。
- `workflow_attachment`——带 `Content-Disposition` 文件名的文件部分。被 `workflow_url` 选中的部分成为主工作流文档；其他每部分暂存其旁，并经与 SPA 相同的加固 include 路径解析（绝对路径、`..`、重复/大小写别名冲突或 `workflow.oxoflow` 键返回 `400 INVALID_INCLUDE_PATH`）。恶意文件名无法逃逸运行工作目录。
- `tags`、`workflow_engine_parameters`——验证形状（`{string: string}` JSON），但**不持久化/不应用**。记录为非行为，而非静默接受。
- `workflow_engine`——可选；若存在必须为 `OXO-FLOW`（否则 `400 UNSUPPORTED_WORKFLOW_ENGINE`）。接受 `workflow_engine_version`，仅记录于 `GetRunLog` 请求回显。

提交通过与 Web UI **相同**的创建运行流水线：限流、持久配额准入、单次受保护运行行插入（`claim_run_row`）、失败时完整补偿的生成前暂存，以及相同生成的 `oxo-flow run` CLI 进程。WES 提交从不携带 `pipeline_id`，因此此界面不演练已保存流水线序列化（“同一已保存流水线并发双提交恰好准入一个”）；它演练的是临时形态：每运行在新建 `runs/<run_id>/` 工作目录执行，因此并发双提交绝不冲突。恰好一个属性由 WES 使用的同一共享 `claim_run_row` 助手保证，并由 `tests/admission_backend_parity.rs` 固定。响应为规范 `RunId` 消息：`{"run_id": "…"}`。

## 读取运行 {#reading-a-run}

`GET /ga4gh/wes/v1/runs/{run_id}/status` 精确返回 `{"run_id": "…", "state": "…"}`。状态为检查点派生的总体状态（与 `GET /api/runs/{id}/status` 相同计算）经上表映射；无工作目录的运行行直接映射存储状态。

`GET /ga4gh/wes/v1/runs/{run_id}`（GetRunLog）返回 `run_id`、`state`、回显 `request`（暂存主文档名 `workflow.oxoflow`、唯一支持的语言/版本，以及运行配置覆盖重新投影为 params 对象；`tags` 回显为空，因为客户端 tags 不持久化）、`run_log`、`task_logs_url`，以及检查点记录输出清单时的 `outputs`。

运行级 `Log` 聚合**一个**规则实例的证据。选择规则有意为之，是多规则运行映射到单日志的最真实方式：

1. 仅考虑尝试已**终止**的 `rule_runs` 记录（有记录状态，或旧记录有退出码）。
2. 优先非成功类（`failed` / `cancelled` / `timed_out` / 旧记录非零退出），否则成功类。
3. 优先类内取最新 `finished_at`；并列按实例名决胜。

理由：工作流 stderr/stdout 按规则存在；WES 客户端需要的是运行为何以此状态结束的证据——有失败时取最后失败尝试，否则最后完成尝试。无终态记录（任何规则完成前被杀或从未启动）的运行**完全不携带**流文本——绝不编造。

`log.stdout` / `log.stderr` 经与逐节点尾部端点相同的门禁读取器解析：sidecar 引用先 stat（普通文件且长度与记录完全一致）；缺失、截断、超大、FIFO 或不可信 sidecar 降级为内联摘录，并添加指明降级的 `system_logs` 条目。未知绝非空成功。`COMPLETE` 的 `log.exit_code` 为 `0`（引擎把完成归因于 CLI 退出码 0）。`EXECUTOR_ERROR` 时取所选尝试记录的退出码；无则用执行器自身加固读取器读取 CLI 包装器 `.exit-code` 记录（普通文件、有界、mtime 不早于运行开始——任何规则记录尝试前被杀仍能指明 CLI 退出），两者均未知时缺席。其他状态不带退出码。

`task_logs_url` 是分页任务列表的**绝对** URL（`…/ga4gh/wes/v1/runs/{run_id}/tasks`），由部署配置构建：声明 `OXO_FLOW_PUBLIC_URL` 时用它（其挂载路径替换 `--base-path`），否则用配置绑定主机/端口加 `--base-path`。绝不由请求 `Host` 或 `X-Forwarded-*` 头构建——`OXO_FLOW_TRUSTED_PROXY` 控制限流所信任的转发客户端 IP，而非来源信任——因此客户端无法伪造公告 URL。每个自有运行均有此字段，包括未启动运行（此时列表为空）。刻意弃用已废弃的无界 `task_logs` 数组：1.1.0 规范自身弃用它并改用 `task_logs_url`，内联返回每任务日志会使大运行日志响应无界。

### 输出投影 {#outputs-projection}

`outputs` 是检查点记录的逐规则输出清单（issue #1426），以规则实例为键：

```json
{
  "outputs": {
    "align_S1": [
      {"path": "aligned.bam", "size": 4096, "sha256": "sha256:…"},
      {"path": "very-large.bam", "size": 99999999}
    ]
  }
}
```

规范将 `outputs` 对象形状留给实现定义。诚信规则：检查点无清单时（旧检查点，或运行无记录输出）该键完全缺席——绝不以空对象声称工作流无产出；仅引擎记录摘要时才有 `sha256`（超过哈希上限的输出、目录和特殊文件保持未哈希）；此处不重新检查文件存在性——该检查由 `provenance verify` 负责。

## 任务（`ListTasks`、`GetTask`） {#tasks-listtasks-gettask}

### 何为任务 {#what-is-a-task}

任务是检查点有 `rule_runs` 记录的一个规则实例——通常为规则成功、失败、超时或取消时引擎写入的记录。这是已记录执行视图，而非计划任务视图，有两种形态须点名：

- 集群路径写入提交时 `running` 占位；列表显示为 `RUNNING`。
- 恢复/重试规则执行期间保留**上次调用**的 `rule_runs` 记录。运行**行**为 `running` 时，任务以当前状态（`RUNNING`）列出，保留尝试的命令、日志、时间和退出码被抑制，`system_logs` 注记说明记录早于当前调用——旧尝试绝不作为当前证据呈现。抑制要求**实际存活**：运行行一旦 `paused` 或终态（进程已停，或租约回收器在崩溃后 finalized 行），检查点在途集已陈旧，因此改为渲染最后记录尝试——其自身结果（`failed → EXECUTOR_ERROR`、`success → COMPLETE`……），附中性注记，绝不声称“正在执行”。若记录仍是当前调用写入的 `running` 提交占位（暂停后 pass marker 仍保留），则报告 `UNKNOWN`，并准确注明记录了提交占位且运行未执行——绝不称为更早尝试。

`when` 门控规则通常无 `rule_runs` 记录（仅有 `when_verdicts` 标记），因此不列出。最新的恢复完成**确实**保留 `rule_runs` 记录，列为 `COMPLETE`。

### 任务 ID 方案 {#task-id-scheme}

`task_id` 是检查点规则实例键的**原样**值（如 `align_S1`，展开的 `rule_sample` 身份）。在检查点存续期间稳定，`ListTasks` 条目与 `GetTask` 路径相同，也是 `rule_runs` 所用键。客户端须对路径保留字符百分号编码（含 `:` 的任务 ID 以 `trim%3Afastq_S1` 请求）；服务器解码段并逐字节匹配键。`TaskLog` 的 `name` 字段为同一实例键：检查点不持久化独立逐实例显示名，因此这是诚实身份，而非派生猜测。

### 排序与分页 {#ordering-and-pagination}

`ListTasks` 按检查点稳定升序任务 ID（`rule_runs` `BTreeMap` 键顺序）返回任务——跨调用确定。分页遵循规范查询参数：

- `page_size`——可选，默认 50，上限 500（允许少返）。零或负值返回 `400 INVALID_PAGE_SIZE`：规范禁止返回超过 `page_size` 的条数，零大小页无法前进（空页加空续页 token 会错误告知遍历结束）。非数字值为共享查询提取器的 `400 INVALID_QUERY`。
- `page_token`——上次调用返回的不透明 `next_page_token`，须原样传回。缺失或空 token 从首页开始。token 为 `t1:<hex>`，载荷为最后服务任务 ID，因此任意实例名可经查询字符串传输。非本服务器签发的 token 返回 `400 INVALID_PAGE_TOKEN`——绝不静默重置首页（会令客户端无限循环）。格式良好但指向检查点已无 ID 的 token 仅作为排他游标。
- 空 `next_page_token` 按规范终止遍历。

分页遍历基于游标而非快照：页间落定的规则出现在游标后且绝不重复，但并发检查点更新在游标*前*插入的任务 ID 不会在本次遍历重访。

### 任务日志投影 {#task-log-projection}

每个 `TaskLog` 携带规范必需的 `id` 和 `name`、`Log` 字段，以及附加逐规则 `state`：

- `state`——逐规则 WES 状态（附加；规范 `TaskLog` 无此字段）。具有证据感知：`when` 门控规则为 `UNKNOWN`，中止连带为 `SYSTEM_ERROR`，两者均带注记；保留的旧尝试绝不改变当前 `RUNNING` 状态。
- `cmd`——展开命令作为单元素数组（引擎记录 shell 命令字符串）。
- `start_time` / `end_time`——来自记录自身尝试时间戳，采用规范 `%Y-%m-%dT%H:%M:%SZ` 形式；无记录时缺席。
- `stdout` / `stderr`——与运行日志**相同**的 OPT-02 门禁 sidecar 读取器（先 stat 普通文件 + 精确记录长度）。注意规范将其类型定义为 URL；本实现返回解析后文本（与运行级日志相同的文档化偏差）。缺失、截断、超大或非普通 sidecar 降级为内联摘录加明确 `system_logs` 注记；已记录内容绝不缺席——绝非空成功。
- `exit_code`——尝试记录代码，未记录时缺席（绝不编造为 0）。
- `system_logs`——诚实注记，无话可说时缺席：流降级、非成功跳过原因（中止连带原样点名引擎 `skip_reason`），或被抑制的保留旧尝试。
- `tes_uri`——省略：引擎无 TES 后端，因此无扩展任务定义可引用。

未知运行或任务返回统一结构化 `404`（运行为 `NOT_FOUND`，任务为 `TASK_NOT_FOUND`）。从未启动的运行无任务：`ListTasks` 返回空页，`GetTask` 返回 `TASK_NOT_FOUND`。存在但不可信的检查点与所有同级读取一样返回 `400 INVALID_CHECKPOINT`。

## 列出运行（`GET /ga4gh/wes/v1/runs`） {#listing-runs-get-ga4ghwesv1runs}

`page_size` 映射到运行列表页限制（默认 50，钳制 1..=500；服务器可少返）。`page_token` 是本服务器签发为 `next_page_token` 的不透明续页 token——游标分页运行列表的 cursor 值（上页最后行 `created_at`）——须原样传回。空 `next_page_token` 按规范表示无更多页。`total_runs` 报告调用方可见的整个匹配总体运行数（`total_runs` 为超规范扩展：1.1.0 `RunListResponse` 仅定义 `runs` 和 `next_page_token`，客户端必须忽略未知属性）。列表项状态来自存储行状态（列表成本低）；逐运行端点从检查点派生更丰富状态。

## service-info {#service-info}

`GET /ga4gh/wes/v1/service-info` 公告：

- `type`: `{group: "org.ga4gh", artifact: "wes", version: "1.1.0"}`
- `workflow_type_versions`: `{"OXO-FLOW": {"workflow_type_version": ["1"]}}`——恰为 `POST /runs` 接受值
- `supported_wes_versions`: `["1.1.0"]`
- `supported_filesystem_protocols`: `["file"]`——提交仅可引用附件；拒绝远程抓取
- `workflow_engine_versions`: 运行中的 oxo-flow 版本
- `system_state_counts`: 调用方可见运行按映射状态分组（聚合 `GROUP BY` 计数，作用域同运行列表；缺席键表示零运行）
- `tags`: `wes_implementation=8-of-8-operations`、`task_operations=implemented`、`conformance=no-official-suite`、`workflow_import=oxo-flow-only`

标签精确陈述事实：完整 1.1.0 操作界面已实现，因无官方一致性套件而未运行。

## 文档化偏差 {#documented-deviations}

为一致性审阅者汇总：

- 错误体使用项目 `{code, message, detail, suggestion}` 信封，而非规范可选 `{msg, status_code}`。
- `Log.stdout` / `Log.stderr` 携带解析文本而非 URL（运行和任务日志均然）。
- 省略已废弃 `RunLog.task_logs` 数组；支持 `task_logs_url` 分页路径。
- `TaskLog` 携带附加 `state`；省略 `tes_uri`。
- 任务是已记录规则实例而非计划节点：`when` 门控规则通常不列出，最新恢复完成列为 `COMPLETE`，恢复/重试规则在检查点保留上次调用记录。运行行为 `running` 时该尝试命令、日志、时间和退出码被抑制（状态 `RUNNING`，附注记）；行为 `paused`/终态时渲染最后记录尝试自身结果及中性注记，绝不作为实时执行（当前 `running` 提交占位为 `UNKNOWN`，附准确占位注记，不声称“更早尝试”）。
- Web `Skipped` 桶非成功：`when` 门控任务报告 `UNKNOWN`，快速中止连带报告 `SYSTEM_ERROR` 并附引擎记录跳过原因；两者均非 `COMPLETE`。
- `page_size = 0` 和负值返回 `400 INVALID_PAGE_SIZE`，而非返回无续页 token 的空页结束遍历。
- `task_logs_url` 为绝对 URL，由部署配置构建（`OXO_FLOW_PUBLIC_URL`，否则绑定主机/端口和 `--base-path`），绝不由请求 `Host`/`X-Forwarded-*` 头构建。若代理重写来源却未声明 `OXO_FLOW_PUBLIC_URL`，URL 指向内部绑定。
- WES 任务日志复用 OPT-02 sidecar 读取器，它信任租户可写检查点内记录的绝对工作目录；读取限制在 `.oxo-flow/rule-logs`（无 `..`、无符号链接父级或终端、精确记录长度），因此重写自身 `checkpoint.json` 的租户只能在此形状内重定向读取。参见 [security.md](security.md#layer-7-tenant-execution-isolation)。
- `UNKNOWN`、`INITIALIZING`、`PAUSED`（逐任务）、`CANCELING`、`PREEMPTED` 绝不从普通引擎状态发送；`SYSTEM_ERROR` 在运行级绝不发送，任务级仅用于中止连带。
- `RunLog.outputs` 使用实现定义的清单形状。

## WES 创建运行的溯源 {#provenance-of-a-wes-created-run}

经 WES 提交的运行在各方面都是普通 oxo-flow 运行：出现在 Web UI 和 `GET /api/runs`，在自身工作目录执行并有检查点，溯源/证明界面原样适用。`GetRunLog` 请求回显报告准入时的配置覆盖（重新投影为 params 对象），`outputs` 报告记录的输出清单。
