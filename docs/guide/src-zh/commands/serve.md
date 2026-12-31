# `oxo-flow serve` {#oxo-flow-serve}

!!! info "中文翻译说明"
    本页由 coding agent 直接依据英文原文逐页翻译；命令、代码、路径和诊断标识符保持不变。如语义存在疑问，请以英文原文为准；欢迎提交术语或译文修正。

    [阅读英文原文](https://oxo-flow-docs.invalid/latest/commands/serve/)

启动 Web 界面服务器。提供用于远程构建、验证和监控工作流的 REST API。

---

## 用法 {#usage}

```
oxo-flow serve [OPTIONS]
```

---

## 选项 {#options}

| 选项 | 短参数 | 默认值 | 说明 |
|---|---|---|---|
| `--host` | — | `127.0.0.1` | 绑定主机地址（环境变量：`OXO_FLOW_HOST`） |
| `--port` | `-p` | `8080` | 监听端口（环境变量：`OXO_FLOW_PORT`） |
| `--mode` | — | `personal` | 部署模式：`personal`、`team` 或 `hpc`（环境变量：`OXO_FLOW_MODE`） |
| `--base-path` | — | `/` | 子路径挂载基础路径，例如 `/oxo-flow`（环境变量：`OXO_FLOW_BASE_PATH`） |
| `--open` | — | — | 启动时在默认浏览器打开界面（环境变量：`OXO_FLOW_OPEN_BROWSER`） |
| `--verbose` | `-v` | — | 启用 debug 级日志 |
| `--quiet` | — | — | 抑制信息性输出——省略 tracing `INFO`/`WARN` 日志行；`Serve: Starting …` 横幅、错误和警告不受影响（已实时验证） |
| `--no-color` | — | — | 禁用彩色输出（也尊重 `NO_COLOR` 环境变量） |

!!! note "绑定地址与个人模式"

    `oxo-flow serve` 默认 `127.0.0.1:8080`。个人模式始终绑定回环地址：当 `--host` 指定非回环地址（例如 `0.0.0.0`）时，服务器会**强制使用 `127.0.0.1` 并输出启动警告**，而不是绑定请求的地址（不会退出）。团队和 HPC 模式绑定配置的 `--host`——传入 `--host 0.0.0.0` 即可对外暴露服务（两种模式都要求身份验证）。设置 `OXO_FLOW_DEV_MODE=1` 时，非回环 `--host` 会在启动时被拒绝。

    独立二进制 `oxo-flow-web`——Docker 镜像的入口——默认 `0.0.0.0:3000`（有意为之：发布的容器端口必须可达），并与 `oxo-flow serve` 共用同一 `effective_bind_host` 个人模式回环强制规则。

---

## 示例 {#examples}

### 使用默认值启动 {#start-with-defaults}

```bash
oxo-flow serve
```

### 绑定所有接口并使用自定义端口 {#bind-to-all-interfaces-on-a-custom-port}

```bash
oxo-flow serve --host 0.0.0.0 -p 3000
```

### 挂载到子路径（用于反向代理） {#mount-under-a-sub-path-for-reverse-proxy}

```bash
oxo-flow serve --base-path /oxo-flow
```

### 桌面应用体验 {#desktop-app-experience}

```bash
oxo-flow serve --open
```

启动服务器并在默认浏览器打开界面。单文件 `.app`/`.dmg`（macOS）和 `.deb`/`.rpm`/`.AppImage`（Linux）包见[桌面应用打包](../how-to/desktop-app.md)。

使用 `--base-path` 时，所有 API 端点都会添加前缀：
```
GET /oxo-flow/api/health
POST /oxo-flow/api/pipelines/validate
```

每个提供的响应——包括挂载根目录（`/oxo-flow/`）的 SPA 索引——都带有基线安全头（`Content-Security-Policy`、`X-Frame-Options` 等）。

---

## 输出 {#output}

```
oxo-flow v0.39.0 — Rust-native bioinformatics pipeline engine
Serve: Starting oxo-flow web server in personal mode on 127.0.0.1:8080
```

!!! note "源码检出需要先构建前端"
    发布二进制和桌面包附带已构建 SPA。**源码检出**不包含：`static/assets/` 由前端构建生成。运行 `serve` 前请执行 `make frontend-build`（或 `cd frontend && npm run build`），否则服务器会报告 `SPA not built`，而不是显示空白页。

    服务器验证 `index.html` 中每个 `assets/…` 引用（不只检查目录存在——旧构建遗留的陈旧 `assets/` 也算缺失），并回退到可操作页面，同时警告指出第一个缺失文件。前端目录按以下顺序解析：`--frontend-dir`（独立 `oxo-flow-web`）、`OXO_FLOW_FRONTEND_DIR`、`FRONTEND_DIR`、可执行文件相对路径的 `static/` 候选，最后是编译期 `static/`；同一条链同时服务索引与 `/assets`，每个回退或缺失资源分支都会记录警告，指出解析路径与补救方式。缺失资源响应带有 `Cache-Control: no-store`，因此构建后新浏览器无需硬刷新。两个注意点：索引（回退或真实）每进程只读取一次，因此启动后发生的前端构建需要服务器**重启**才能生效；已按旧 `immutable` 头缓存旧构建 404 的浏览器仍需一次硬刷新——`no-store` 只防止*新的*缓存污染。

---

## API 端点 {#api-endpoints}

服务器运行后，以下 REST 端点可用。完整规范位于 `/api/openapi.json`。

!!! warning "旧式 `/api/workflows/*` 路由"
    旧文档提到的 `GET /api/workflows`、`POST /api/workflows/validate`、`POST /api/workflows/graph` 和 `GET /api/environments` 来自旧路由器，**不由** `oxo-flow serve` 提供。请改用下方 `/api/pipelines/*` 端点。

### 流水线路由 {#pipeline-routes}

| 方法 | 端点 | 说明 |
|---|---|---|
| `GET` | `/api/health` | 健康检查（状态 + 版本） |
| `GET` | `/api/openapi.json` | OpenAPI 3.1 规范 |
| `GET` / `POST` | `/api/pipelines` | 列出/保存流水线 |
| `POST` | `/api/pipelines/parse` | 将 TOML 内容解析为结构化流水线 |
| `POST` | `/api/pipelines/validate` | 验证流水线 TOML 和 DAG |
| `POST` | `/api/pipelines/prepare` | 展开通配符并解析环境 |
| `POST` | `/api/pipelines/dag` | 将 DAG 构建为 JSON |
| `POST` | `/api/pipelines/format` | 规范化 TOML 格式化 |
| `POST` | `/api/pipelines/lint` | Lint 流水线 |
| `POST` | `/api/pipelines/stats` | 聚合流水线统计 |
| `POST` | `/api/pipelines/diff` | 比较两个流水线 |
| `POST` | `/api/pipelines/export` | 导出 Docker/Singularity 打包 |
| `POST` | `/api/pipelines/search` | 按名称、标签、内容搜索流水线 |
| `GET` / `PUT` / `DELETE` | `/api/pipelines/{id}` | 获取/更新/删除流水线 |
| `POST` | `/api/pipelines/{id}/fork` | 分叉流水线 |
| `POST` | `/api/pipelines/{id}/share` | 共享流水线 |
| `POST` | `/api/pipelines/import` | 从 URL 导入流水线 |

### 运行路由 {#run-routes}

| 方法 | 端点 | 说明 |
|---|---|---|
| `GET` / `POST` | `/api/runs` | 列出运行（游标分页）/创建运行 |
| `GET` | `/api/runs/{id}` | 运行详情 |
| `GET` | `/api/runs/{id}/status` | 实时状态（节点、时间线、资源） |
| `GET` | `/api/runs/{id}/dag-status` | DAG JSON + 每节点实时状态 |
| `GET` | `/api/runs/{id}/diagnostics` | 诊断引擎结果（31 种错误模式） |
| `GET` | `/api/runs/{id}/logs` | 执行日志 |
| `GET` | `/api/runs/{id}/results` | 输出文件和 QC 指标 |
| `POST` | `/api/runs/{id}/retry` | 智能重试（仅失败 + 下游） |
| `POST` | `/api/runs/{id}/cancel` | 取消运行中的工作流 |
| `POST` | `/api/runs/{id}/pause` | 暂停运行中的工作流 |
| `POST` | `/api/runs/{id}/resume` | 恢复暂停的工作流 |
| `GET` | `/api/runs/{id}/report` | 运行报告 |
| `POST` | `/api/runs/{id}/report/ask` | 就报告提问 |
| `POST` | `/api/runs/{id}/report/visualize` | 可视化报告数据 |

`POST /api/runs` 根据你发送的 `toml_content` 构建运行；其他字段可选：`max_jobs`（转为 `-j`；省略时在此端点默认为 4，`0` 表示自动，`n` 表示最多同时运行 `n` 个作业）、`dry_run`、`keep_going`（`-k`）、`pipeline_id`（将运行关联到已保存流水线——每个新运行仍有自己的不可变 `runs/<run_id>/` 工作目录，且已保存流水线一次只允许一个活跃运行）和 `cluster_id`（在配置的 SSH 集群上执行）。`GET /api/runs` 按**游标**分页——使用上一页最后一行的 `created_at`——返回 `{ items, next_cursor, total }`，而不是编号分页。见 [Web API 参考](../reference/web-api.md#create-run)。

### 其他路由 {#other-routes}

| 方法 | 端点 | 说明 |
|---|---|---|
| `POST` | `/api/auth/login` | 登录（用户名/密码） |
| `GET` | `/api/auth/me` | 当前会话信息 |
| `GET` | `/api/license` | 许可证状态 |
| `POST` | `/api/license/upload` | 上传商业许可证文件 |
| `POST` | `/api/ai/translate` | 自然语言 → 已验证流水线（SSE：`/api/ai/translate/stream`） |
| `POST` | `/api/ai/explain` | 解释运行失败并建议修复 |
| `POST` | `/api/ai/interpret` | 解读结果 |
| `POST` | `/api/ai/optimize` | 优化流水线参数 |
| `GET` / `POST` | `/api/ai/config` | 获取/更新 AI 配置 |
| `POST` | `/api/chat/send` | 与 AI 助手聊天 |
| `POST` | `/api/data/analyze` | 扫描文件 → 检测格式、建议流水线 |
| `GET` / `POST` | `/api/templates` | 列出/创建模板 |
| `POST` | `/api/plugins/validate` | 验证插件清单 + 签名 |
| `GET` | `/api/events` | SSE 事件流（实时执行更新） |
| `GET` | `/api/hpc` | HPC 调度器状态（仅 hpc 模式） |

### 示例：健康检查 {#example-health-check}

```bash
curl http://127.0.0.1:8080/api/health
```

```json
{
  "status": "ok",
  "version": "0.39.0",
  "mode": "personal",
  "uptime_secs": 12,
  "components": {
    "database": { "status": "ok", "latency_ms": null },
    "filesystem": { "status": "ok", "latency_ms": null },
    "scheduler": null,
    "ai_provider": { "status": "disabled", "latency_ms": null },
    "ai_key_storage": "plaintext",
    "engine": null
  },
  "resources": { "cpu_pct": 0.0, "memory_used_pct": 0.0, "disk_used_pct": 0.0 },
  "license": {
    "license_type": "academic",
    "valid": true,
    "commercial_use": "requires_authorization",
    "contact": "w_shixiang@163.com",
    "message": "Free for academic use. Commercial use requires authorization."
  }
}
```

提供方活跃时 `components.ai_provider` 为 `{"status": "connected"}`，否则为 `{"status": "disabled"}`——包括 `OXO_FLOW_AI_PROVIDER=disabled` 固定关闭 AI 的情况。启动日志报告相同的固定状态。固定关闭期间，生成/聊天端点返回 `AI_NOT_CONFIGURED`，仅运行时的 `POST /api/ai/config` 返回 `409 AI_DISABLED_BY_ENV`，持久化设置仍会保存（满足空密钥契约时，`PUT /api/ai/config/server|user` 返回 200 和 `applied_to_runtime: false`——需要密钥的提供方若没有可用的存储/请求密钥则返回 `400 AI_KEY_REQUIRED`——且绝不重新配置运行时），`POST /api/ai/test` 报告 `disabled` 而不联系提供方。Web 配置绝不写入或清空 CLI 配置文件 `~/.oxo-flow/ai_config.json` 的 `provider`/`api_url`/`model`/`api_key`；它只持久化其采样 `temperature`（issue #1785）。

### 示例：验证流水线 {#example-validate-a-pipeline}

```bash
curl -X POST http://127.0.0.1:8080/api/pipelines/validate \
  -H "Content-Type: application/json" \
  -d '{"toml_content": "[workflow]\nname = \"test\"\n[[rules]]\nname = \"s1\"\ninput = []\noutput = [\"out.txt\"]\nshell = \"echo hi > out.txt\""}'
```

```json
{
  "valid": true,
  "errors": [],
  "rules": 1,
  "dependencies": 0,
  "missing_inputs": [],
  "warnings": []
}
```

---

## 注意 {#notes}

- Web 服务器使用 [axum](https://github.com/tokio-rs/axum) 构建，运行于 tokio 异步运行时
- CORS 默认仅允许 localhost；使用 `OXO_FLOW_ALLOWED_ORIGINS` 覆盖
- 服务器面向开发和内部使用——生产部署请置于反向代理（nginx、Caddy）之后
- 完整端点和身份验证文档见 [Web API 参考](../reference/web-api.md)

## 安全：配置身份验证 {#security-configuring-authentication}

默认情况下，所有用户账户均**禁用**。启动服务器前必须至少设置以下环境变量之一，否则不会接受任何登录：

```bash
export OXO_FLOW_ADMIN_PASSWORD="<strong-password>"
export OXO_FLOW_USER_PASSWORD="<strong-password>"
export OXO_FLOW_VIEWER_PASSWORD="<strong-password>"
oxo-flow serve
```

**开发模式**（仅限本地测试）：设置 `OXO_FLOW_DEV_MODE=1` 可接受任何用户的 `password == username` 登录（`admin/admin`、`user/user`、`viewer/viewer` 等）。**绝不在生产或多用户环境中使用 `OXO_FLOW_DEV_MODE=1`。**
