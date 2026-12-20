# Webhook 通知 {#webhook-notifications}






!!! info "中文翻译说明"
    本页由 coding agent 直接依据英文原文逐页翻译；命令、代码、路径和诊断标识符保持不变。如语义存在疑问，请以英文原文为准；欢迎提交术语或译文修正。

    [阅读英文原文](https://traitome.github.io/oxo-flow/latest/reference/webhook/)

oxo-flow 包含 Webhook 客户端（`oxo_flow_core::webhook`，位于 `webhook` cargo 特性之后——默认启用），可将工作流和规则执行事件的 JSON 通知发送到 Slack、Microsoft Teams、Discord 或任何自定义 HTTP 端点等外部服务。

> **状态说明：** 只要存在 `[webhook]` 表，`oxo-flow run` 就会分发工作流级事件——开始时 `workflow_started`，结束时 `workflow_completed`/`workflow_failed`——并在每个调度规则达到终止状态（成功、执行失败或生成/暂存错误）时分发规则级事件 `rule_completed`/`rule_failed`。分发为尽力而为：端点失败只记录警告，绝不改变运行状态。规则事件仅在列入 `events` 时交付；默认订阅仅为 `workflow_completed`。

## 配置 {#configuration}

Webhook 由 `WebhookConfig` 结构描述：

| 字段 | 类型 | 默认值 | 说明 |
|---|---|---|---|
| `url` | String | —（必填） | Webhook 端点 URL。 |
| `method` | String | `"post"` | HTTP 方法：`post`、`put` 或 `get`。 |
| `headers` | Map | `{}` | 请求包含的自定义 HTTP 头。 |
| `events` | Array of String | `["workflow_completed"]` | 订阅事件（见下文）。省略时，**仅**使用 `workflow_completed`。 |
| `secret` | String | 无 | HMAC-SHA256 签名密钥。 |
| `timeout_secs` | Integer | `30` | 请求超时秒数。 |
| `max_retries` | Integer | `3` | 失败最大重试次数（指数退避：1 秒、2 秒、4 秒……）。 |

### 配置示例 {#example-configuration}

```toml
url = "https://hooks.slack.com/services/YOUR/WEBHOOK/URL"
events = ["workflow_started", "workflow_completed", "workflow_failed"]
method = "post"
headers = { "X-Custom" = "value" }
secret = "my-shared-secret"  # Used for HMAC-SHA256 signature
timeout_secs = 30
max_retries = 3
```

## 支持的事件 {#supported-events}

事件以 snake_case 序列化。在 `events` 数组中列出即可订阅：

| 事件名 | 说明 |
| --- | --- |
| `workflow_started` | 工作流执行开始时触发。 |
| `workflow_completed` | 工作流成功结束时触发。 |
| `workflow_failed` | 工作流失败时触发。 |
| `rule_completed` | 调度规则成功结束时触发。`data.rule` 携带规则名称。 |
| `rule_failed` | 调度规则失败时触发——执行失败（带退出码）或生成/暂存错误（退出码 `-1`）。`data.rule` 指出规则；`data.error` 携带最后一行 stderr（敏感值已脱敏），与检查点记录一致。 |

Webhook 模块没有 `RuleStarted` 或 `RuleSkipped` 事件：被 `when` 门禁跳过或由检查点采用的规则不发送任何内容（核心执行器的 `ExecutionEvent` 日志流同样没有 `workflow_cancelled` 变体——中断表现为带 `interrupted by <signal>` 跳过原因的 `rule_failed` 记录）。

省略 `events` 数组时，默认订阅仅为 `["workflow_completed"]`。

## 负载 {#payload}

`json` 负载是标准 HTTP POST 请求，带 `Content-Type: application/json`。正文为 `WebhookPayload`：

```json
{
  "event": "rule_failed",
  "workflow_name": "variant-calling",
  "timestamp": "2026-05-18T12:00:00Z",
  "data": {
    "total_rules": 12,
    "succeeded": 10,
    "failed": 1,
    "skipped": 1,
    "duration_ms": 45210,
    "rule": "align_reads",
    "exit_code": 1,
    "error": "bwa: command not found"
  },
  "version": "0.37.0"
}
```

字段详情：

- `event`——snake_case 事件名。
- `workflow_name`——工作流名称。
- `timestamp`——ISO 8601 时间戳。
- `data`——事件特定字段；仅存在与该事件相关的字段（`total_rules`、`succeeded`、`failed`、`skipped`、`duration_ms`、`rule`、`exit_code`、`error`）。
- `version`——发送通知的 oxo-flow 版本。

### Slack 格式 {#slack-format}

对于 Slack 兼容端点，`WebhookPayload::to_slack_payload()` 将负载转换为 `{"text": "...", "blocks": [...]}` 消息，带每事件状态表情（绿色成功、红色失败），直接兼容 Slack Incoming Webhooks。

## 安全（HMAC 签名） {#security-hmac-signatures}

如果设置 `secret` 字段，oxo-flow 会对负载正文计算 RFC-2104 HMAC-SHA256 签名，并放入 `X-OxoFlow-Signature` HTTP 头（已按发布的 RFC 4231 测试向量验证）：

```http
POST /alerts HTTP/1.1
Host: api.my-monitoring.com
Content-Type: application/json
X-OxoFlow-Signature: hmac-sha256=abcdef1234567890abcdef1234567890abcdef1234567890abcdef1234567890

{"event": "rule_failed", ...}
```

接收端点可用此签名验证 Webhook 请求确实来自你的 oxo-flow 执行，且负载在传输中未被篡改。

**不跟随重定向。** Webhook URL 通常内嵌凭据（Slack/Discord incoming-webhook 令牌位于路径中），请求头绑定到该单一端点——`X-OxoFlow-Signature` HMAC 和你配置的任何自定义 `headers`。因此 oxo-flow 绝不会将请求重放到重定向目标：3xx 响应报告为非成功状态，请求错误也绝不在消息中回显配置 URL（凭据）。如果端点移动，请直接配置最终 URL。

**旧方案。** 原实现使用非标准带密钥 SHA-256（`sha256=hex(sha256(secret‖body))`）签名，尽管头名称如此，它*不是* HMAC-SHA256。现有使用方仍可通过 `signature_scheme = "sha256-keyed"` 使用，且已冻结：发出警告，请将验证器切换到 `hmac-sha256`，该旧方案将在未来大版本移除。默认值为 `"hmac-sha256"`。
