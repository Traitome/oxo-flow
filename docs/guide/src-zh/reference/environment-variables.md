# 环境变量 {#environment-variables}

!!! info "中文翻译说明"
    本页由 coding agent 直接依据英文原文逐页翻译；命令、代码、路径和诊断标识符保持不变。如语义存在疑问，请以英文原文为准；欢迎提交术语或译文修正。

    [阅读英文原文](https://oxo-flow-docs.invalid/latest/reference/environment-variables/)

本页是 oxo-flow 读取的主要环境变量的操作员参考（少数范围狭窄、仅限单页的开关在其适用页面记录，并由本页链接）。除非某行另有说明，CLI、`oxo-flow-web` 服务器和桌面外壳共享相同变量。这些开关背后的子系统契约见链接页面；部分变量会覆盖的工作流 `[engine]` 和 `[resource_budget]` 键见[工作流格式](workflow-format.md)。

| 变量 | 必需 | 默认值 | 说明 |
|----------|----------|---------|-------------|
| `OXO_FLOW_MODE` | 否 | `personal` | `oxo-flow serve` 的服务模式：`personal`（回环、无认证）、`team` 或 `hpc`——同 `--mode` |
| `OXO_FLOW_HOST` | 否 | `127.0.0.1` | `oxo-flow serve` 的绑定主机（同 `--host`） |
| `OXO_FLOW_BASE_PATH` | 否 | `/` | 应用挂载的子路径（同 `--base-path`） |
| `OXO_FLOW_OPEN_BROWSER` | 否 | 未设置（关闭） | `oxo-flow serve --open` 的环境变量形式：派生后台任务，等待 800 ms 后在默认浏览器打开 `http://<host>:<port><base-path>`（macOS 用 `open`，Linux 用 `xdg-open`，Windows 用 `cmd /c start`），尽力而为——缺少打开程序时输出带 URL 的提示，绝不使 `serve` 失败。仅接受小写 `true` 和 `false`（clap 布尔解析器拒绝 `1`、`yes`、`on`、大写和空值，退出码 2）；命令行 `--open` 绕过此变量。由调用 `oxo-flow serve --open` 的桌面启动器使用；独立 `oxo-flow-web` 二进制没有等价标志，也不读取它。参见 [`serve`](../commands/serve.md) |
| `OXO_FLOW_CONFIG` | 否 | 未设置（回退至 `./oxo-flow.web.toml`，再至 `~/.config/oxo-flow/web.toml`） | 平台配置 TOML 路径。候选查找顺序：此变量、进程工作目录中的 `oxo-flow.web.toml`、`~/.config/oxo-flow/web.toml`（`$HOME`）；按序尝试，不可读路径跳过，首个可读文件解析错误时警告并保持平台配置未加载（不回退至后续候选）。为 `oxo-flow serve` 和 `oxo-flow-web` 服务器设置提供最低优先级层（`[server]`：`mode`、`host`、`port`、`base_path`；CLI 标志 > 存在环境绑定的环境变量 > 文件 > 内置默认值——独立 `oxo-flow-web` 不为 `--base-path` 绑定环境变量，而 `oxo-flow serve` 读取 `OXO_FLOW_BASE_PATH`），`[ai]` 默认值（`provider`、`api_url`、`model`、`temperature`、`api_key_env`；显式 `OXO_FLOW_AI_PROVIDER` 优先于文件，否则文件覆盖自动检测的 shell 凭据——未设置 `provider` 时其字段覆盖当前活动的提供方——而 DB 设置在 provider/api_url/model/密钥上优先于文件并保留 `temperature`，只有移除该字段的平台文件才能将其重置；密钥通过 `api_key_env` 留在环境变量中），以及启动时幂等导入 DB 的 `[[clusters]]` SSH 定义（既有 DB 行优先）。未知字段会被明确拒绝。参见[平台配置](../how-to/deploy-modes.md#platform-configuration) |
| `OXO_FLOW_ALLOWED_ORIGINS` | 否 | localhost 来源 | Web 服务器的逗号分隔 CORS 白名单；空值 = 仅 `localhost:3000`/`:5173` 和 `127.0.0.1:3000`/`:5173`。同一来源列表也是 OAuth 重定向目标的服务器端白名单（issue #1141） |
| `OXO_FLOW_AI_PROVIDER` | 否 | 自动检测 | `"claude"`、`"openai"`、`"openai-responses"`、`"deepseek"`、`"ollama"` 或 `"disabled"`。`openai` 是 Chat Completions（`/chat/completions`），`openai-responses` 是 OpenAI Responses API（`/responses`）；两者是共享 `OPENAI_*` 环境变量家族的不同类型，绝不自动互相改写。未设置 = 从标准提供商凭据自动检测（`ANTHROPIC_AUTH_TOKEN`、`OPENAI_API_KEY`、`DEEPSEEK_API_KEY`、`OLLAMA_HOST`……）；`openai-responses` 仅显式选择，绝不自动检测；只有无法解析时才为 `disabled`，显式 `disabled` 始终优先——在配置文件、平台配置和 DB 层加载后固定，因此它们无法复活已禁用的注册表。此状态下 `GET /api/health` 报告 `components.ai_provider.status = "disabled"`，仅运行时的 `POST /api/ai/config` 返回 `409 AI_DISABLED_BY_ENV`，持久化的 `PUT /api/ai/config/server` 和 `/api/ai/config/user` 端点仍保存其数据库行（200、`applied_to_runtime: false`，绝不重配置已固定的运行时；需要密钥的提供商若无可用存储/请求密钥则返回 `400 AI_KEY_REQUIRED`），`POST /api/ai/test` 返回 `success: false` / `provider: "disabled"`，不发起网络调用 |
| `OXO_FLOW_AI_API_KEY` | 否 | — | 通用 API 密钥回退值 |
| `OXO_FLOW_AI_API_URL` | 否 | （提供商默认值） | 自定义 API 端点 URL。空值或纯空白 = 未设置，采用提供商默认值（issue #1700） |
| `OXO_FLOW_AI_MODEL` | 否 | （提供商默认值） | 模型名称覆盖。空值或纯空白 = 未设置，采用提供商默认值（issue #1700） |
| `OXO_FLOW_AI_CONFIG` | 否 | `$HOME/.oxo-flow/ai_config.json` | 显式 AI 配置文件路径，读取和写入**均**使用（`ai_config_path()`）。设置后为权威路径：跳过旧版 `$HOME/.config/oxo-flow/ai_config.json` 迁移回退。空值 = 未设置；相对路径基于进程 cwd；保存时创建父目录。CLI 的 `ai setup` 是 `provider`/`api_url`/`model`/`api_key` 的唯一写入者；源自 Web 的重配置只持久化采样 `temperature` 字段，绝不写入或清空这些字段（issue #1785）。测试/CI 的隔离开关——此前一个进程内 Web 测试未设置它，覆盖了操作员真实配置（测试隔离事故）。测试体系在 `crates/oxo-flow-web/tests/common/mod.rs` 和 `tests/common/mod.rs` 设置它 |
| `OXO_FLOW_AI_MAX_TOKENS` | 否 | `16384`（Claude）/ 未设置（OpenAI 兼容） | 输出 token 上限。Claude/Anthropic 后端**始终**发送（默认 16384），针对推理块计入 `max_tokens` 的思考型后端校准。OpenAI 兼容请求仅在显式设置变量时以 `max_tokens` 发送（未设置 = 省略字段，采用端点默认值）；无效值警告一次并保持省略。字段刻意使用 `max_tokens`——要求 `max_completion_tokens` 的端点不会自动映射。`openai-responses` 后端遵循相同的仅显式契约，使用 Responses 字段名 `max_output_tokens`。Ollama 忽略它 |
| `OXO_FLOW_AI_CONTEXT_TOKENS` | 否 | 未设置 | 为代理较小模型的第三方声明的上下文窗口（如 `131072`）。共享估算器/钳制器（1.5× 安全系数 + 4096 token 余量，下限 1024）在发送输出预算前从窗口减去估算输入：Claude 后端始终启用；OpenAI 兼容请求仅在显式设置 OXO_FLOW_AI_MAX_TOKENS 时启用。未设置 = 不钳制。Ollama 忽略它 |
| `OXO_FLOW_AI_FALLBACK` | 否 | `auto` | Web `POST /api/ai/translate` 的提供商回退策略。`auto` 保留历史链（操作用户提供商 → 配置的运行时 → 环境发现的 Claude/OpenAI/Ollama），每次回退记录 WARN；`disabled` 将链限制为首个可用提供商（操作用户的，否则运行时），使显式提供商固定不会花费另一套凭据。无法识别的值警告并保持 `auto`。两种模式下计费尝试（最大轮次、空/无效响应、工具错误）均为终态——**不**尝试下一提供商。无可用密钥的非禁用逐用户行会在两种模式下禁用共享层级（请求返回 `503 AI_NOT_CONFIGURED`，而不是借用共享凭据）。CLI 和 Web 聊天无跨提供商回退链——此开关仅影响 translate |
| `OXO_FLOW_AI_TIMEOUT_SECS` | 否 | `300` | 所有 AI 提供商后端的逐请求超时。一次操作员观察中，某 Anthropic 兼容端点后的 GLM 思考轮耗时 145 s（单一提供商/主机；非基准）——旧 120 s 默认值会在轮中途杀死它。较慢端点可继续调高，并配合 `OXO_FLOW_AI_MAX_TOKENS`。也是非流式 Web AI JSON 路由（`POST /api/chat/send/json`、`POST /api/ai/translate`、`POST /api/ai/explain`、`POST /api/ai/interpret`、`POST /api/ai/optimize`）的**总**预算：路由预算比提供商超时早 1 秒触发，超时类提供商错误归类为同一 `504 AI_TIMEOUT`，因此无论哪个计时器先到期，文档化行为均成立 |
| `OXO_FLOW_MASTER_KEY` | 否 | — | 静态加密 AI 提供商密钥的 AES-256-GCM 种子（本地 DB 中以 `v1:` 开头的行）。未设置 = 明文旧模式 |
| `ANTHROPIC_AUTH_TOKEN` | 否 | — | Claude/Anthropic API 密钥（覆盖 OXO_FLOW_AI_API_KEY） |
| `ANTHROPIC_API_KEY` | 否 | — | `ANTHROPIC_AUTH_TOKEN` 的别名（同一凭据链与优先级） |
| `CLAUDE_API_KEY` | 否 | — | `ANTHROPIC_AUTH_TOKEN` 的别名（同一凭据链与优先级） |
| `ANTHROPIC_BASE_URL` | 否 | `https://api.anthropic.com/v1/messages`（端点；基址 `https://api.anthropic.com`） | Anthropic 兼容 API 端点 URL |
| `ANTHROPIC_MODEL` | 否 | `claude-sonnet-4-20250514` | Claude 模型名称 |
| `OPENAI_API_KEY` | 否 | — | OpenAI API 密钥（覆盖 OXO_FLOW_AI_API_KEY）；`openai`（Chat Completions）与 `openai-responses`（Responses API）共享 |
| `OPENAI_BASE_URL` | 否 | `https://api.openai.com/v1/chat/completions`（`openai`）/ `https://api.openai.com/v1/responses`（`openai-responses`） | OpenAI 家族端点 URL：对 `openai`，基础地址追加 `/chat/completions`（见 [AI CLI 参考](ai-cli.md) 中的规范化）；对 `openai-responses`，基础地址追加 `/responses` 并拒绝 `/chat/completions` URL |
| `OPENAI_MODEL` | 否 | `gpt-4o` | OpenAI 模型名称（`openai` 与 `openai-responses` 共享） |
| `DEEPSEEK_API_KEY` | 否 | — | DeepSeek（OpenAI 兼容）API 密钥（覆盖 OXO_FLOW_AI_API_KEY） |
| `DEEPSEEK_BASE_URL` | 否 | `https://api.deepseek.com/v1/chat/completions` | 自定义 DeepSeek 端点 URL |
| `OLLAMA_HOST` | 否 | — | 本地 Ollama 端点（启用 Ollama 自动检测） |
| `OLLAMA_MODEL` | 否 | （提供商默认值） | Ollama 模型名称（显式 `model` 覆盖时沿用规范模型层级；#948 P2-3） |
| `OXO_FLOW_FRONTEND_DIR` | 否 | — | 已构建前端 dist 目录路径。独立 `oxo-flow-web` 二进制还接受 `--frontend-dir DIR`，其优先级高于此变量；裸 `FRONTEND_DIR` 作为旧版回退（仅在此变量未设置时检查）。解析顺序：`--frontend-dir` > `OXO_FLOW_FRONTEND_DIR` > `FRONTEND_DIR` > 可执行文件相对路径的 `static/` 候选 > 编译期 `crates/oxo-flow-web/static`；空值被忽略。同一条链同时解析 SPA 索引与 `/assets`，每个回退或缺失资源分支都会记录警告，指出解析路径以及 `cd frontend && npm run build` / `make frontend-build` 补救方式 |
| `OXO_FLOW_LICENSE` | 否 | 未设置（平台配置目录、旧版 `~/.config/oxo-flow/license.oxo.json` 中首个存在者；否则内置学术许可） | 签名许可 JSON 文件（`oxo-flow-license-v1`）路径，使用 Ed25519 对照内置 Traitome 公钥离线验证。`oxo_license` / `check_license()` 的发现规则：设置此变量时，仅读取其去除首尾空白后的路径，即使缺失或无效也不回退到默认位置；未设置时，依次从平台配置目录（macOS 为 `~/Library/Application Support/io.traitome.oxo-flow/license.oxo.json`；Linux 为 `$XDG_CONFIG_HOME/oxo-flow` 或 `~/.config/oxo-flow`）和旧版 `~/.config/oxo-flow/license.oxo.json` 选择首个**存在**候选。仅验证所选文件——读取、解析、Schema 或签名失败均**不**尝试下一位置；`check_license()` 回退至内置学术许可。`oxo-flow license` 无路径参数时读取（显式 `oxo-flow license <path>` 直接验证该文件并忽略变量）；Web 服务器启动横幅、`X-OxoFlow-License` 响应头和 `GET /api/license` 是不查阅它的静态学术文本。仅供参考——无 DRM、功能锁或运行时强制执行。参见[许可模型](license.md) |
| `NO_COLOR` | 否 | 未设置 | 标准无颜色约定：设置后 CLI 输出去除 ANSI 颜色（同全局 `--no-color` 标志）；命令级 `--no-color` 优先 |
| `RUST_LOG` | 否 | 未设置 | CLI/Web 日志的标准 `tracing` 环境过滤器（如 `debug`、`oxo_flow=trace`）；未设置时使用由 `-v`/`--quiet` 驱动的默认级别 |
| `DATABASE_URL` | 否 | `sqlite://oxo-flow.db` | `oxo-flow serve`、`oxo-flow-web`、桌面端和 `oxo-flow runs gc` 共享的数据库选择：`postgres://`/`postgresql://` URL 选择 PostgreSQL 后端（需要 `postgres` 编译特性；发布的 Docker 镜像未包含），其他值保持 SQLite。Web 领域处理器通过统一 `StorageBackend` 路由；CI 冒烟测试（`services: postgres`）在实时服务器上验证 Schema 引导 + 核心 `StorageBackend` CRUD，存储契约已于 2026-11-05 对照 `postgres:16` 实时验证，已有单主机并发/崩溃恢复/实例共享测量（`docs/superpowers/audits/postgres-ledger-2026-11-19.md` 及 #1402 活动 `docs/superpowers/audits/postgres-two-instance-2026-11-26.md`，ROADMAP 12.1“已实现并验证”），但独立物理主机、生产规模、逐查询网络超时、数据库介质损坏和跨主机时钟偏差仍未测量。运行端点通过与后端无关的 `RUNS_REQUIRE_STORAGE_BACKEND` 门禁——不能从此门禁推断生产对等性缺失 |
| `OXO_FLOW_PORT` | 否 | `8080` | Web 服务器端口（也可通过 `--port` 设置）。独立 `oxo-flow-web` 二进制默认 `3000` |
| `OXO_FLOW_ADMIN_PASSWORD` | Team/HPC | — | 管理员登录密码。team/hpc 模式下若 ADMIN/USER/VIEWER_PASSWORD 均未设置至少一个，服务器仍启动但在设置前拒绝所有登录（启动时警告） |
| `OXO_FLOW_USER_PASSWORD` | Team/HPC | — | 标准用户登录密码 |
| `OXO_FLOW_VIEWER_PASSWORD` | Team/HPC | — | 只读登录密码 |
| `OXO_FLOW_DEV_MODE` | 否 | 未设置 | `"1"` 接受任意用户的 `password == username` 登录（仅本地开发）。team/hpc 模式下设置它时服务器拒绝在非回环绑定启动；personal 模式已强制回环（警告并忽略请求的非回环主机），因此开发模式也不会网络暴露启动 |
| `OXO_FLOW_DISABLE_RATE_LIMIT` | 否 | 未设置 | `"1"` 禁用所有限流器——按 IP 的 API 中间件、登录暴力破解防护和专用运行创建限流器（#213）：每条路径均“关闭即彻底关闭”（仅测试） |
| `OXO_FLOW_RATE_LIMIT_MAX` | 否 | `100` | API 限流器的每 IP 请求额度（仅 `/api` 路径；SPA 外壳、`/assets/...`、静态文件及其他非 API 路由绝不计入——issue #1887），按窗口计。至少为 `1`；无法解析或零值警告并回退默认值 |
| `OXO_FLOW_RATE_LIMIT_WINDOW_SECS` | 否 | `60` | API 限流器的滑动窗口秒数。最小 `1`，上限 `86400`（一天）；无法解析、零值或越界值警告并回退默认值 |
| `OXO_FLOW_OAUTH_REDIRECT_URI` | 否 | `http://localhost:{bound_port}/api/auth/oauth/callback`（跟随绑定端口：`oxo-flow serve` 8080，`oxo-flow-web` 3000；未绑定回退 3000） | 向 OAuth 提供商（ORCID）注册的重定向 URI；位于代理后或使用非默认端口时设置。未设置（且未给出显式请求值）时，默认值由服务器实际绑定的端口推导——标准 `oxo-flow serve` 为 `http://localhost:8080/api/auth/oauth/callback`，`oxo-flow-web` 为 `http://localhost:3000/api/auth/oauth/callback`——仅在尚未绑定端口时回退到 3000。其来源始终在 OAuth 重定向白名单中（issue #1141），签发的 `state` 绑定到精确 URI |
| `OXO_FLOW_PULL_MAX_BYTES` | 否 | `1073741824`（1 GiB） | `pull`/包下载上限（校验和验证前缓冲）；较大包需调高 |
| `OXO_FLOW_OUTPUT_TAIL_BYTES` | 否 | `65536`（64 KiB） | 逐规则**完整** stdout/stderr 尾部上限（issue #1520 OPT-02）：每个终态尝试将受限完整尾部**写入一次**到逐运行 sidecar `.oxo-flow/rule-logs/<percent-encoded-instance>.{stdout,stderr}.tail`（暂存写入、无 fsync、尽力而为——写入失败降级为内联摘录，绝不使规则失败），检查点记录引用其精确字节长度；sidecar 字节数上限为 2 × 规则数 × 此上限，并随运行工作目录销毁。检查点内联 `stdout_tail`/`stderr_tail` 是受限**摘录**（`OXO_FLOW_TAIL_EXCERPT_BYTES`）；sidecar 读取缺失/非普通文件/截断/超大均视为未知，绝非空成功。设置值高于 1 MiB 下限时，内存捕获窗口同步扩大。无效/零值警告并回退默认值 |
| `OXO_FLOW_TAIL_EXCERPT_BYTES` | 否 | `2048`（2 KiB） | checkpoint.json 中逐规则持久化的内联 stdout/stderr **摘录**（`stdout_tail`/`stderr_tail`，issue #1520 OPT-02）：流的前半 + 后半以 `…` 标记连接，使 status/report/AI 完成诊断保持低成本，完整尾部位于逐运行 sidecar。`0` 有效（无内联摘录——仅 sidecar 记录）；无效值警告并回退默认值 |
| `OXO_FLOW_MANIFEST_HASH_MAX_BYTES` | 否 | `67108864`（64 MiB） | 每个成功规则记录的逐规则**输出清单**内容哈希上限（issue #1426）：每个展开的声明输出记录大小，普通文件不超过此上限时另记 `sha256`。`resume` 默认验证清单（输出缺失、大小改变、内容变化或未哈希的规则会重跑）；超过上限的输出仅记大小并视为未验证，因此大型 BAM/CRAM/VCF 产物需调高（每次完成的哈希成本按比例增加）或传入 `resume --trust-mtime`。无效/零值警告并回退默认值——拼写错误绝不会静默禁用内容哈希。独立于 `--provenance`；仅约束输出清单（输入清单保持 64 MiB 策略）。本地 Web 生成环境白名单转发它，使 Web 本地生成的运行、重试和恢复与直接 CLI 运行使用相同上限（Web 集群运行在远程主机执行暂存副本，使用远程 CLI 自身环境） |
| `OXO_FLOW_CHECKPOINT_MAX_BYTES` | 否 | `67108864`（64 MiB） | **检查点文件读取**的读取侧上限（issue #1520 OPT-05）：加载器读取前先 stat，因此现有非普通检查点路径（FIFO/socket/device/directory）无需打开即被拒绝（无写入者的 FIFO 会永久阻塞），超过上限的普通文件被拒绝并指明大小、上限和此变量。覆盖所有通过 `CheckpointState::load_from_file` 加载检查点的读者（CLI `status`/`resume`/`wait`/`report`/`repair`，以及 Web 运行 status/DAG/instances/diagnostics/ai-status/retry/explain 读取）；检查点缺失保持历史错误契约。OPT-02 将尾部移入 sidecar 后从 256 MiB 收紧（实测：噪声 N=1000 检查点缩至数 MB——`benches/execution/results/`；64 MiB 约为该上限 10 倍；仍携带完整内联尾部的旧版 OPT-02 前检查点可能超过它，读取需调高此变量——拒绝信息会指明）。无效/零值警告并回退默认值——拼写错误绝不会静默禁用门禁 |
| `OXO_FLOW_MAX_GPUS` | 否 | 未设置（= 不执行限制） | 容量级**本地** GPU 并发上限（issue #1486 D1）。未设置或 `0` 保持历史行为：本地 `resources.gpu`/`resources.gpu_spec` 仅作元数据，绝不门禁派发（本地执行器警告，`lint` 报告信息级 `W044`）。设为 `N` 时，并发运行规则最多准入 `N` 个 GPU 单元：规则需求为 `max(resources.gpu, resources.gpu_spec.count)`（两字段为替代拼写，绝不相加），预留为 `min(demand, N)`，超容量规则预留整个池并独占运行；每个终态路径（成功/失败/取消）均归还**已存储**预留，而非原始需求。显式 `--max-gpus` 优先于环境，包括 `--max-gpus 0`（文档化的退出开关，即使导出环境也强制关闭限制）；无标志时应用环境，`0`/未设置即关闭，与 `--max-threads`/`--max-memory` 一致。本地路径上非数字或负环境值为**硬错误**（拼写错误绝不会静默禁用上限）。仅本地：`run --profile` 警告并忽略标志/环境，绝不解析环境（畸形值不会使集群运行失败），渲染 GPU 指令保持不变（GPU 分配是集群调度器职责）。池按进程/运行隔离，非跨进程（独立 `oxo-flow run` 调用不协调；需主机守护进程）。容量加**尽力而为的设备固定**：预留将最低空闲逻辑索引作为 `CUDA_VISIBLE_DEVICES`/`HIP_VISIBLE_DEVICES` 导出给规则 shell 及 `pre_exec` 钩子（显式 `envvars` 优先）。主机进程后端和 Singularity/Apptainer 可见固定；Docker 不向容器转发变量，因此那里仅自身 `environment.gpus` 标志控制设备暴露。仍无主机 GPU 枚举、设备内存/计算隔离，也无法对忽略变量的工具隐藏设备；`environment.gpus` 不计为需求。本地 Web 生成环境白名单转发它，使 Web 本地生成运行遵守相同上限。文档：`docs/guide/src/commands/run.md`（本地 GPU 容量）、`docs/guide/src/reference/workflow-format.md`、`LIMITATIONS.md` |
| `OXO_FLOW_HOOK_TIMEOUT_SECS` | 否 | `300` | `pre_exec`、规则级和工作流级钩子的逐钩子超时（issue #1015 H-3）。钩子输出通过与规则 shell 相同的受限收集器捕获；`pre_exec` 超过期限会中止规则，尽力而为钩子警告。无效或 `0` 值回退默认值，使拼写错误绝不会禁用中止。集群作业脚本中的内联 `pre_exec`（`run --profile`、`cluster submit`）在作业 shell 下运行，因此由调度器/作业而非此超时控制其时间 |
| `OXO_FLOW_TMPDIR` | 否 | — | `[engine] tmp_dir` 的逐调用覆盖（#907）：将 `TMPDIR`/`TMP`/`TEMP` 注入每个规则 shell 和钩子（规则级 + 工作流级），并导出相同变量到每个集群作业脚本（issue #1013 C2）。值原样使用——必须为绝对路径（不展开 `~/` 或 `..`）；相对值基于进程 cwd，不同于基于工作流目录的配置键。运行启动时按需创建（节点看到共享文件系统路径；提交主机执行 mkdir） |
| `OXO_FLOW_ENV_PASSTHROUGH` | 否 | 未设置 | 重新准入规则 shell 和钩子的环境变量名逗号分隔列表（issue #1108，RB-15）。规则/pre_exec/钩子 shell 在 `env_clear()` 加固定白名单（`PATH`、`HOME`、`LANG`、`LC_*`、声明 `envvars` 和 `TMPDIR`/`TMP`/`TEMP` 三项）下运行，因此无环境变量的规则不能再从自身环境读取引擎的 `ANTHROPIC_AUTH_TOKEN`/云令牌；名称首尾空白修剪，空条目忽略。使用环境变量而非 `[engine]` 键，因为需求是主机/调用级，与 `OXO_FLOW_TMPDIR` 类似。同一白名单隔离 `oxo-flow cluster submit` 为 SLURM/PBS/SGE/LSF 生成的 HPC 作业脚本（它们用 `env -i ...` 包裹规则命令和数组派发行，因为调度器默认导出提交主机环境）、参考构建 shell 和 `batch` 语法糖 shell（#1233），Web 生成路径转发此变量及所列名称值，使 Web 生成运行复现直接 CLI 契约（#1241，审阅）。本地 docker/singularity 规则还重新准入 `CONTAINER_DAEMON_ENV_VARS` 中的精确容器守护进程名称（issue #1173，RB-15 残余：`DOCKER_HOST`、`DOCKER_CONFIG`、`DOCKER_CERT_PATH`、`DOCKER_TLS_VERIFY`、`DOCKER_BUILDKIT`，以及 `APPTAINER_*`/`SINGULARITY_*` 的 cachedir/bind/tmpdir/localcachedir 对——精确名称，绝非前缀；声明 `envvars` 仍优先）；远程云派发（k8s/aws/gcp）绝不将提交主机环境转发进作业体——作业只见镜像自身 `ENV`、声明 `envvars` 和路由的 `OXO_FLOW_SENSITIVE_<n>` 密钥引用（边界由测试按后端固定，issue #1171）；未来若增加环境转发，必须通过同一白名单 |
| `OXO_FLOW_MODULE_INIT_PATHS` | 否 | 标准 init 链 | `modules` 规则包装器和主机模块验证所 source 的 HPC 模块 init 脚本的路径分隔符（Unix 为 `:`）覆盖（issue #1656）：未设置时，按序 source 每个匹配的默认脚本——`/etc/profile.d/modules.sh`、`/etc/profile.d/lmod.sh`、`/etc/profile.d/z00_lmod.sh`（Lmod 最后，以便双安装主机上 Lmod 优先），然后 `$MODULESHOME/init/bash`、`/usr/share/modules/init/bash`、`/usr/share/Modules/init/bash`、`/opt/Modules/default/init/bash` 仅在无 `module` 命令时；设置时仅按序 source 所列文件；空值禁用 init source（Lmod 的 `$LMOD_CMD` 和 `modulecmd` 回退仍适用）。相对条目基于引擎进程 cwd 规范为绝对路径，使探测与规则包装器（在规则工作目录运行）一致；`$LMOD_CMD` 本身必须为绝对路径，因为规则 shell 从规则工作目录使用它——包装器/探测前导会忽略相对值（回退到 `modulecmd` 或缺失命令分支）。从引擎进程环境读取（非规则 shell），在渲染包装器/运行探测时解析。由本地 Web 生成白名单转发；Landlock 沙箱下自定义 init 脚本目录须经 `OXO_FLOW_SANDBOX_READ_PATHS` 授予 |
| `OXO_FLOW_MODULE_PROBE_TIMEOUT_SECS` | 否 | `30` | 每次主机模块系统探测（版本检查和顺序模块加载验证）的正整数秒上限（issue #1656）：超时探测杀死整个探测进程组，并以点名模块的方式失败关闭。超过 `86400` 的值钳制为 `86400`，无效或 `0` 值回退 `30`，使拼写错误或超大值绝不会溢出探测期限。由本地 Web 生成白名单转发，使 Web 生成运行与直接 CLI 使用相同上限 |
| `OXO_FLOW_ENV_PREFER` | 否 | 未设置 | 操作员后端偏好的逗号分隔列表（issue #1605），如 `pixi,conda,singularity`。优先于工作流 `[cluster] environment_prefer` 列表，并替换每条规则编写的 `environment.prefer`；仅此处命名的已声明后端有资格，并按此顺序尝试（列出时 `system` 仍有资格）。拼写错误或重复为硬错误并点名变量。若列表排除了规则声明的所有后端，选择失败关闭并给出可操作诊断，而非静默运行主机 shell。由本地 Web 生成白名单转发，使 Web 生成运行与直接 CLI 选择相同后端 |
| `OXO_FLOW_STRICT_PLACEHOLDERS` | 否 | 未设置（门禁开启） | 执行期占位符门禁的逐调用覆盖（issue #1078 F2）：`0`/`false`/`no`/`off` 为仍含未绑定引擎占位符的工作流恢复历史“警告并执行”行为；`1`/`true`/`yes`/`on` 强制门禁开启。无法解析的值警告并回落到 `[engine] strict_placeholders`（默认开启）——拼写错误绝不会静默禁用门禁 |
| `OXO_FLOW_DISK_TICK_SECS` | 否 | `60` | 运行处于 Hold 暂停期间磁盘压力测量的间隔秒数（#843）。无效或 `0` 值静默回退默认值 |
| `OXO_FLOW_DISK_HOLD_ROUNDS` | 否 | `2` | 运行中止前 Hold 下的宽限暂停轮数（#843）；中止消息列出精确计数。无效或 `0` 值回退默认值，使拼写错误绝不会禁用中止 |
| `OXO_FLOW_SPAWN_WATCHDOG_SECS` | 否 | `600` | 本地运行调度器检查仍标记为 *Running* 却无活动子进程的规则的秒数阈值（issue #685）。看门狗每 30 s 固定触发。正整数；无法解析或 `0` 值静默回退默认值——拼写错误绝不会禁用看门狗。资源池中等待的规则报告为良性 WARN；未排队规则在触发次数低于重新排队阈值时记录状态 `dispatched-not-forked` 的 ERROR，升级触发时记录状态 `requeued`。阈值从规则最近一次在资源池中等待或拥有活动子进程的触发时刻起算，因此结束长时间排队的规则仍有完整的阈值时间来启动子进程。排队 WARN 使用独立计数，绝不计入重新排队。仅本地执行（集群配置运行使用集群驱动）；本地 Web 生成白名单转发此变量和 `OXO_FLOW_SPAWN_WATCHDOG_REQUEUE_FIRES`，使 Web 生成 CLI 运行使用相同阈值和重排队升级。参见[工作流格式](workflow-format.md)中的 Spawn watchdog 说明 |
| `OXO_FLOW_SPAWN_WATCHDOG_REQUEUE_FIRES` | 否 | `6` | 本地调度器将未排队规则重新排为 Pending、而非任其泳道卡死的连续未排队 ERROR 触发次数（issue #872）。正整数；无法解析或 `0` 值回退默认值——拼写错误绝不会禁用重排队。仅当规则既不在资源池中等待、也没有活动子进程，且该状态已持续超过 `OXO_FLOW_SPAWN_WATCHDOG_SECS` 时，触发才计数。默认下首次触发在 600 s，此后每 30 s，因此 6 次约 13 分钟；看到活动子进程、规则在资源池中等待或规则重排队时计数重置（无累计重排队上限）。重排队杀死卡死进程树、中止从未 fork 的生成任务、释放资源池预留、清除检查点 running-set 条目，并在规则再次就绪时重新派发。仅本地执行；本地 Web 生成白名单转发此变量（以及 `OXO_FLOW_SPAWN_WATCHDOG_SECS`），使 Web 生成 CLI 运行使用相同重排队阈值。参见[工作流格式](workflow-format.md)中的 Spawn watchdog 说明 |
| `OXO_FLOW_WEB_RLIMIT_CPU_SECS` | 否 | 未设置（= 不安装） | Web 生成路径安装在生成的 CLI 及其整个进程树上的操作员级 `RLIMIT_CPU` 上限，单位为 CPU 秒（#1129，RB-01a）。未设置**且** `0` 均表示“不安装”；无法解析的值警告并视为未设置。超过上限的进程收到 `SIGXCPU`（然后 `SIGKILL`），使失控规则可观察地失败，而非占满服务器核心。仅 Linux——非 Linux 为空操作 |
| `OXO_FLOW_WEB_RLIMIT_NPROC` | 否 | 未设置（= 不安装） | Web 生成路径与 `OXO_FLOW_WEB_RLIMIT_CPU_SECS` 一同安装的操作员级 `RLIMIT_NPROC` 进程上限（#1129，RB-01a）。未设置**且** `0` 均表示“不安装”。统计服务器**真实 uid** 拥有的每个进程，而非仅此运行树——应设为远高于服务器稳态进程数（防 fork 炸弹，非逐运行配额）。仅 Linux——非 Linux 为空操作 |
| `OXO_FLOW_WEB_SANDBOX` | 否 | 未设置（= 沙箱关闭） | Web 生成运行的逐运行 OS 文件系统/网络沙箱（#1129，RB-01）：`landlock` 在 `pre_exec` 钩子安装内核 Landlock 规则集（Linux 5.13+），使 CLI 及其派生的每个规则 shell 只能读取+执行系统目录和引擎二进制，并写入运行工作目录、运行临时目录和操作员引擎目录——`/proc`、`/sys`、`/etc`、服务器 `$HOME` 和其他租户工作目录在内核层被拒绝；内核 6.7+（ABI v4）另拒绝 TCP bind/connect，6.10+/6.12+（ABI v5/v6）限制抽象 UNIX socket 和信号。**失败关闭**：任何配置或内核错误都拒绝生成并标记运行失败——拼写错误的值绝不会静默禁用门禁。非 Linux 上请求此模式会报错。已强制执行与残余矩阵见 Web API 参考 |
| `OXO_FLOW_SANDBOX_READ_PATHS` | 否 | — | 授予沙箱运行的绝对只读目录树逗号分隔列表（参考数据、工具安装）；授权为读取 + 列目录 + 执行，绝不写入。相对条目被拒绝（失败关闭）。仅在启用 `OXO_FLOW_WEB_SANDBOX` 时读取 |
| `OXO_FLOW_SANDBOX_WRITE_PATHS` | 否 | — | 在自动可写集合（运行工作目录、`OXO_FLOW_TMPDIR`、`OXO_FLOW_MODULE_CACHE`、`OXO_FLOW_ENV_STORE`、`$HOME/.oxo-flow/locks`）之外，授予沙箱运行的绝对读写目录树逗号分隔列表。注意：授予的可写树由服务器账户的**所有**运行共享——只授予数据/工具树，绝不授予另一租户工作区。相对条目被拒绝（失败关闭） |
| `OXO_FLOW_WEB_SANDBOX_NET` | 否 | `deny`（沙箱开启时） | 沙箱运行的网络姿态：`deny` = 内核支持处拒绝 TCP bind/connect（尽力而为——ABI < 4 内核记录警告），`require` = 内核无法拒绝 TCP 时失败关闭（绝不允许运行联网租户的操作员），`off` = 无网络限制。无法识别的值使生成失败（失败关闭）。仅 Linux；6.x 内核的 Landlock ABI 不覆盖 UDP/ICMP（文档化残余） |
| `OXO_FLOW_WEB_ISOLATION` | 否 | 未设置（= 关闭） | 本地 Web 生成运行的逐运行**用户 + PID 命名空间**隔离（issue #1401，RB-01 残余）：`userns` 通过 `unshare --user --map-root-user --pid --fork --mount-proc --kill-child=SIGTERM -- …` 生成 CLI，使运行在命名空间内为 uid 0（外部为服务器 uid——工作目录/检查点所有权不变），作为私有 PID 命名空间的 PID 1 并拥有私有 `/proc`，无法看到或向主机/兄弟租户进程发信号（主机侧信号仍可送达——取消正依赖此机制），取消时整体拆除（组 SIGTERM 直达命名空间 init；unshare 父进程自身终止时 `--kill-child=SIGTERM` 兜底；init 忽略 SIGTERM 时由 5 s SIGKILL 升级覆盖；组 SIGKILL/SIGSTOP 直接送达）。接受值：`off`（或未设置/空值 = 禁用）、`userns`、`cgroupv2-uid`。无法识别的值**使生成失败**（拼写错误绝不会静默禁用隔离）。使用前以精确包装器 argv 探测可用性（成功探测按进程缓存；失败可重试）；请求但不可用的模式使生成失败并指明修复方法——绝不静默降级。主机前提：`kernel.unprivileged_userns_clone=1`，Ubuntu 24.04 上需有向服务器二进制授予 `userns,` 的 AppArmor 配置（首选）或 `kernel.apparmor_restrict_unprivileged_userns=0`；安装 util-linux `unshare`。与 `OXO_FLOW_WEB_SANDBOX=landlock` **互斥**（失败关闭）：在 Landlock ABI 4 主机实测，`unshare` 经 forked 子进程的动态 `/proc/<pid>` 写入 `uid_map`/`gid_map`/`setgroups`，而 pre-exec 静态规则集无法命名它——授予主机 `/proc` 会重新暴露所有进程。RLIMIT 安装在包装器上并继承。仅 Linux 且**仅本地**（集群/远程运行在另一主机执行）。`userns` 残余：单 uid 映射；`RLIMIT_NPROC` 按真实 uid 而非命名空间分区统计；UDP/ICMP 不受限；无文件系统限制（使用 Landlock，一次一种模式）。第三个值 `cgroupv2-uid`（issue #1520 OPT-20 原型，仅 Linux，根服务器，与 Landlock 和 sudo 载荷互斥）组合逐运行专用 uid（经 `setpriv` 从 `OXO_FLOW_RUN_UID_POOL` 取）、逐运行 cgroup v2 和拒绝符号链接的 `0700` 工作目录限制——见后续行和 `docs/guide/src/reference/web-api.md`（逐运行 cgroup + uid 组合） |
| `OXO_FLOW_RUN_UID_POOL` | 否 | 未设置（= 模式不可用） | 为 `OXO_FLOW_WEB_ISOLATION=cgroupv2-uid` 保留的数字 uid 范围 `first-last`（如 `24000-24015`）（#1520 OPT-20 原型）：服务器为每个活动运行租用一个 uid，通过 util-linux `setpriv` 应用，拆除时归还。不创建账户；每个 uid 必须非零且**不是**现有 `/etc/passwd` 账户（探测拒绝冲突范围——以真实账户运行会继承其文件访问权）。模式必需（缺失使生成失败，失败关闭）；池按服务器进程隔离（多实例租用暂缓；服务器崩溃丢失租约） |
| `OXO_FLOW_RUN_GID` | 否 | = 运行 uid | `cgroupv2-uid` 下与池 uid 一同应用的主 gid。仅数字；拒绝 `0`（root 组）。不授予附加组 |
| `OXO_FLOW_CGROUP_ROOT` | 否 | `/sys/fs/cgroup/oxo-flow` | `cgroupv2-uid` 在其下创建逐运行 cgroup（`<root>/<run-id>`）的已委派 cgroup v2 子树；控制器（必需 `+memory +pids`，设置 `OXO_FLOW_CGROUP_CPU_MAX` 时加 `+cpu`，提供时加 `+io`）在父级和根级 `cgroup.subtree_control` 上幂等启用（内核“无内部进程”规则使写入失败时，错误会指明 systemd 委派替代方案）。同一运行 ID 的陈旧 cgroup 使生成失败（失败关闭） |
| `OXO_FLOW_CGROUP_MEMORY_MAX` | 否 | = 运行声明内存（按 `RLIMIT_DATA` 方式设置下限），否则 `max` | `cgroupv2-uid` 的逐运行 cgroup `memory.max` 字节覆盖；大于 0 的数字或 `max`。无此开关时运行声明内存成为 cgroup 上限，因此租户内存尖峰会在自己的 cgroup 内被 OOM 杀死 |
| `OXO_FLOW_CGROUP_SWAP_MAX` | 否 | 未设置（= 主机默认，无限 swap） | `cgroupv2-uid` 的逐运行 cgroup `memory.swap.max`；数字（字节，`0` 有效）或 `max`。**实测**（tx-ubuntu，6 GiB swap）：仅 `memory.max` 限制内存计费，不限制含 swap 后备的总量——租户超过上限的尖峰会被换出而非 OOM 杀死；设为 `0` 获得硬 OOM 语义 |
| `OXO_FLOW_CGROUP_PIDS_MAX` | 否 | = `OXO_FLOW_WEB_RLIMIT_NPROC`，否则 `max` | `cgroupv2-uid` 的逐运行 cgroup `pids.max` 覆盖；运行 uid 不同时每个运行有独立进程预算（rlimit 按 uid，cgroup 上限按 cgroup——仅设置 rlimit 开关时两者数值相同） |
| `OXO_FLOW_CGROUP_CPU_MAX` | 否 | 未设置（= 无 cpu 上限） | `cgroupv2-uid` 的逐运行 cgroup `cpu.max`，使用内核 `"$MAX $PERIOD"` 语法（如 `200000 100000`）或 `max`；仅在主机提供 `cpu` 控制器时写入——设置值但无 cpu 控制器会使生成失败（失败关闭） |
| `OXO_FLOW_ENV_STORE` | 否 | 未设置（存储禁用） | **可选**共享 pixi/venv 环境存储（#904）：设置非空路径即激活（位置**就是**激活条件）——每个环境按内容键在该根目录下物化一次，工作流树持有符号链接；未设置 = 保持 #904 前的树内自包含环境。通过 `oxo-flow env gc` 回收（检查点引用 + 年龄门禁，先 `--dry-run`）；损坏链接在下次运行自动重建。按进程变量：多用户服务器上每个选择启用的用户各用独立存储，除非操作员让所有人指向共享路径 |
| `OXO_FLOW_AI_FETCH_ALLOW` | 否 | — | 免受 AI fetch/MCP SSRF 防护的逗号分隔主机名/IP 字面量（#204、#518）；仅用于可信内部端点。也豁免通过 Web AI 配置端点保存、并在提供商解析/启动恢复时筛查的提供商 `api_url`（#1779）——team/hpc 模式否则拒绝 loopback 与内部目标。仅控制可达性——数据释放另由 `OXO_FLOW_AI_FETCH_TRUSTED_ORIGINS` 控制 |
| `OXO_FLOW_AI_FETCH_TRUSTED_ORIGINS` | 否 | 未设置（无预授权来源） | 模型发起 `fetch_url` 调用时预授权数据释放的逗号分隔精确来源（#1123，审计 AI-05），如 `https://docs.example.com,http://127.0.0.1:9000`。`scheme://host[:port]`，省略默认端口，忽略路径，无通配符/后缀别名；无法解析条目警告并忽略。未设置/空值 = 每次模型发起 fetch 均需明确人工批准，非交互会话拒绝。与 `OXO_FLOW_AI_FETCH_ALLOW` 不同（SSRF 可达性） |
| `OXO_FLOW_AI_SESSION_DIR` | 否 | `.oxo-flow/ai_sessions`（cwd 本地，否则 `$HOME/.oxo-flow/ai_sessions`） | 重定向 AI 会话归档（issue #1040）。写入采用临时文件 + 原子重命名；失败/中止运行持久化 `outcome: "Failed"` 及原因，保留策略绝不清理不足 10 分钟的归档。测试体系及共享/只读项目树应设置它 |
| `OXO_FLOW_MCP_TOKEN` | 否 | — | 通用 bearer token（#948 P3-7），仅作为 `Authorization: Bearer …` 发送给 `OXO_FLOW_MCP_TRUSTED_ORIGINS` 所列 MCP 来源（#1123）；对其他端点完全扣留；从环境读取，绝不从技能清单读取；绝不记录日志（连前缀也不记录） |
| `OXO_FLOW_MCP_TOKEN_<SERVER>` | 否 | — | 逐服务器 bearer token 覆盖（服务器名大写，非字母数字 → `_`，如 `fs-gdrive` → `OXO_FLOW_MCP_TOKEN_FS_GDRIVE`）；优先于 `OXO_FLOW_MCP_TOKEN`，且构造上按目的地限定，无需信任列表条目 |
| `OXO_FLOW_MCP_TRUSTED_ORIGINS` | 否 | 未设置（绝不释放通用 token） | 批准接收通用 `OXO_FLOW_MCP_TOKEN` 的逗号分隔精确来源（#1123），如 `https://mcp.example.com,http://127.0.0.1:9000`。`scheme://host[:port]`，无通配符/后缀；接受 `mcp://` 拼写并映射为其 `http://` 传输来源；无法解析条目警告并忽略。仅控制凭据释放——MCP 可达性仍需 `OXO_FLOW_AI_FETCH_ALLOW` |
| `OXO_FLOW_UNSAFE_WILDCARDS` | 否 | 未设置 | 设为 `"1"` 放松通配符安全默认字符集检查（#203）；命令替换值仍被阻止，并记录一次警告 |
| `OXO_FLOW_RUNS_RATE_LIMIT` | 否 | `5` | POST /api/runs 每身份每分钟运行创建额度（#213）；`0` 禁用专用限流器 |
| `OXO_FLOW_TRUSTED_PROXY` | 否 | 未设置 | `"1"` 使限流器在标识客户端时信任客户端提供的 `X-Forwarded-For` / `X-Real-IP` 头（审计轨迹完全不记录 IP）。除非服务器位于会覆盖这些头的代理后，否则保持未设置——否则客户端可伪造身份并绕过登录限流器 |
| `OXO_FLOW_PUBLIC_URL` | 否 | 未设置 | 操作员声明的公开来源，用于生成分享 URL（#907 R16）：Web 服务器无原生 TLS，因此默认分享 URL 使用本地绑定主机/端口的 `oxo+http://`（IPv6 字面量加括号）；设置如 `https://flows.example.com`（建议带 scheme——无 scheme 值会警告并强制为 `oxo+http://`；空值警告并视为未设置；无主机的值（包括仅端口 `:8080`）警告并忽略，改为生成本地 URL），以便反向代理 TLS 部署生成 `oxo+https://flows.example.com/share/<token>`——声明的 authority 替代本地主机/端口猜测；若值自带挂载路径（`https://flows.example.com/oxo-flow`），则替换（而非叠加）本地 `--base-path` 前缀。覆盖路径上 IPv6 字面量也加括号。导入接受两种 scheme |
| `OXO_FLOW_SESSION_TTL_HOURS` | 否 | `24` | 每个签发会话（登录 + OAuth 回调）的小时寿命，issue #976。最小 `1`，上限 `8760`（一年）；无法解析或越界值警告并回退默认值。仅在创建会话时读取——既有会话保留签发时有效期 |
| `ORCID_CLIENT_ID` / `ORCID_CLIENT_SECRET` | Team/HPC | — | 启用 `ORCID` 登录的 ORCID OAuth 应用凭据；两者都必须设置（配合 `OXO_FLOW_OAUTH_REDIRECT_URI`） |
| `ORCID_SANDBOX` | 否 | 未设置 | 设置（任意值，甚至空值）将 ORCID 登录指向 `sandbox.orcid.org` 而非生产环境——用于针对 ORCID 沙箱成员资格测试 OAuth 流程 |
| `GITHUB_CLIENT_ID` / `GITHUB_CLIENT_SECRET` | Team/HPC | — | 启用 `GitHub` 登录的 GitHub OAuth 应用凭据；两者都必须设置，否则回调拒绝提供商（`GITHUB_CLIENT_ID not set`）。配合 `OXO_FLOW_OAUTH_REDIRECT_URI` |
| `OXO_FLOW_BIN` | 否 | — | Web 服务器/桌面端用于生成运行的 `oxo-flow` CLI 二进制显式路径（二进制搜索第一步，先于 cargo-target 查找和 `PATH`）；操作员可通过启动引擎探测将有意固定与过时 `PATH` 命中区分开 |
| `OXO_FLOW_WORKSPACE` | 否 | `workspace`（相对进程 cwd） | 所有 Web 服务器用户数据的根目录：`users/<u>/inputs/`、`users/<u>/runs/<run_id>/`（每个运行不可变工作目录；#1130 前的 `users/<u>/pipelines/<pipeline_id>/` 树不再写入）。用户名/运行 ID 经遍历验证；容器部署应指向持久卷 |
| `OXO_FLOW_MODULE_CACHE` | 否 | `~/.cache/oxo-flow/modules` | git 固定 `[[include]]` 模块检出的缓存根（`<repo>@<ref>@<hash>` 布局）；只读 `$HOME` 或共享缓存可覆盖。参见工作流格式参考的 `[[include]]` 节 |
| `OXO_REGISTRY_MIRRORS` | 否 | — | singularity/apptainer/docker 镜像拉取的容器注册表镜像映射：分号分隔的 `host=mirror` 对（如 `docker.io=mirror.gcr.io;quay.io=quay-mirror.example.com`）；不区分大小写，仅重写带注册表的规格（其他 scheme 直通）；缓存键保留原始规格。参见中国镜像参考 |
| `OXO_FLOW_K8S_DOCKER_SOCKET` | 否 | 未设置（= 关闭） | `"1"`/`"true"` 将 Kubernetes 节点的 `/var/run/docker.sock` 挂载进生成的 Job Pod（hostPath 类型 `Socket`），并导出 `DOCKER_HOST=unix:///var/run/docker.sock`——这是命令需要访问节点守护进程的作业的**仅回退**通道（本地 SIF/conda/pixi/venv/modules 等不可渲染环境把包装器折入命令，或调用 docker 的 `system` 规则）。规则镜像必须携带 docker CLI，且挂载授予相当于主机 root 的访问权——仅可选、可信单操作员集群；无法识别的值保持关闭。自 #1388 起，`docker = "<spec>"` 或 `singularity = "docker://<spec>"` 环境渲染为 Pod 自身镜像（丢弃本地包装器，刻意**不**附此 socket——Pod 无法使用）；不可渲染环境在 Job 中标注 `oxoflow.io/environment-render: wrapper-fallback`，并逐规则记录在检查点 `cluster_images` 映射（`provenance verify` 打印它，仅当提交主机本地 docker 离线报告摘要时记录摘要）。注册表受限节点另在渲染时通过 `OXO_REGISTRY_MIRRORS` 重写 manifest `image`（身份/标注保留原始规格）。实测证据：`docs/superpowers/audits/kubernetes-image-render-2026-11-25.md` |
| `OXO_FLOW_K8S_IMAGE_RENDER` | 否 | 未设置（镜像渲染开启） | `0`/`false`/`no`/`off` 强制 Kubernetes 后端对可渲染容器环境使用 #1388 前的**包装器回退**（issue #1388）：重新提交折叠的 `docker run`/`singularity exec` 包装器；docker 规则需要工作目录外主机路径或嵌套容器时，配合 `OXO_FLOW_K8S_DOCKER_SOCKET=1`。真值保持镜像渲染开启；无法识别的值警告并保持开启（默认）。强制回退被标注并记录为 `wrapper-fallback`；`system` 规则始终记录/标注为 `system`（无包装器） |
| `OXO_ENV_LOCK_TIMEOUT_SECS` | 否 | `7200`（2 h） | 逐环境创建锁（`~/.oxo-flow/locks/` 下 flock，每环境一个——不同环境永不互相阻塞）的最大等待时间；并发构建同一环境的运行排队而非竞争，过期时以诊断快速失败而非挂起。持有者死亡时 OS 释放锁 |
| `OXO_S3_FORCE_PATH_STYLE` | 否 | 未设置 | `"1"`/`"true"` 对 S3 兼容服务器（MinIO、LocalStack）强制路径式 S3 寻址（`https://endpoint/bucket/key` 而非虚拟主机式）；配合 `AWS_ENDPOINT_URL`。参见云存储参考 |
| `OXO_FLOW_CLUSTER_BACKEND` | 否 | `slurm` | 未传 `-b/--backend` 时 `oxo-flow cluster submit` 的默认后端：`slurm`、`pbs`、`sge`、`lsf`、`kubernetes`/`k8s`、`aws-batch`、`gcp-batch` 或 `tencent-batch`。参见集群命令参考 |
| `TENCENTBATCH_INSTANCE_TYPE` | 否 | `S5.MEDIUM4` | `tencent-batch` 后端写入每任务内联 MANAGED 计算环境的 CVM 实例类型（`ComputeEnv.EnvData.InstanceType`）。该后端的 profile `queue` 键携带可用性 `Placement.Zone`（必需），`account` 携带 `ImageId`（必需） |
| `TENCENTBATCH_ENV_ID` | 否 | 未设置（内联环境） | 指向**预创建**命名计算环境（`tccli batch CreateComputeEnv`），而非内联匿名环境：任务引用 `EnvId` 并完全丢弃 `ComputeEnv`（`account`/ImageId 随后不用）。实测：某些账户匿名作业级环境创建失败，而相同载荷在命名环境上可运行至 SUCCEED |
| `OXO_FLOW_SECRET_REFS` | 否 | — | 云派发的操作员侧密钥引用映射（issue #1120，RB-12）：`NAME=REFERENCE` 对，以 `;`/`,`/换行分隔（如 `OXO_FLOW_SENSITIVE_0=projects/p/secrets/token/versions/latest`），为每个路由的 `OXO_FLOW_SENSITIVE_<n>` 注入为 GCP Batch `taskSpec.environment.secretVariables` 条目；畸形条目警告并跳过，绝不猜测。AWS Batch 的 `SubmitJob` 无 secrets 字段（改为在作业定义映射名称——该映射在那里被忽略）；Kubernetes 使用 `oxoflow-secrets` Secret。参见工作流格式 `[config]` 节和 run-on-cluster.md |

## Docker Compose AI 提供商示例 {#docker-compose-ai-provider-examples}

Compose 会透传 AI/部署环境：`docker-compose.yml` 将下列变量声明为无值的 `environment:` 条目，因此主机导出的变量会流入容器（`OXO_FLOW_AI_PROVIDER=... docker compose up -d` 可直接使用）。未设置变量在容器内直接缺席。

**Claude（Anthropic）：**
```bash
OXO_FLOW_AI_PROVIDER=claude ANTHROPIC_AUTH_TOKEN=sk-ant-<YOUR-KEY> docker compose up -d
```

**通过 Anthropic 兼容 API 使用 DeepSeek：**
```bash
OXO_FLOW_AI_PROVIDER=claude \
  ANTHROPIC_BASE_URL=https://api.deepseek.com/anthropic \
  ANTHROPIC_AUTH_TOKEN=sk-<YOUR-KEY> \
  ANTHROPIC_MODEL=deepseek-chat \
  docker compose up -d
```

**OpenAI 兼容（DeepSeek、Groq、Azure 等）：**
```bash
OXO_FLOW_AI_PROVIDER=openai \
  OPENAI_BASE_URL=https://api.deepseek.com/v1 \
  OPENAI_API_KEY=sk-<YOUR-KEY> \
  OPENAI_MODEL=deepseek-chat \
  docker compose up -d
```

**OpenAI Responses API：**
```bash
OXO_FLOW_AI_PROVIDER=openai-responses \
  OPENAI_BASE_URL=https://api.openai.com/v1 \
  OPENAI_API_KEY=sk-<YOUR-KEY> \
  OPENAI_MODEL=gpt-4o \
  docker compose up -d
```

**Ollama（本地）：**
```bash
OXO_FLOW_AI_PROVIDER=ollama docker compose up -d
```

## 另请参见 {#see-also}

- [AI 驱动的 CLI](ai-cli.md)——提供商解析、凭据优先级和会话归档
- [Web API](web-api.md)——由这些变量门禁的服务器行为
- [Run](../commands/run.md)——`OXO_FLOW_MAX_GPUS`、`OXO_FLOW_TMPDIR` 和磁盘压力变量等执行开关
- [工作流格式](workflow-format.md)——多个变量会覆盖的 `[engine]` / `[resource_budget]` 键
