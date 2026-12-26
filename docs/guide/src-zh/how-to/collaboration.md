# 在团队间共享和版本化流水线 {#share-and-version-pipelines-across-a-team}

!!! info "中文翻译说明"
    本页由 coding agent 直接依据英文原文逐页翻译；命令、代码、路径和诊断标识符保持不变。如语义存在疑问，请以英文原文为准；欢迎提交术语或译文修正。

    [阅读英文原文](https://oxo-flow-docs.invalid/latest/how-to/collaboration/)

本指南介绍如何通过 Web API 复制、比较、共享和导入流水线 —— 跨用户和团队协作的基础操作。

## 概览 {#overview}

| 操作 | 描述 | 端点 |
|-----------|-------------|----------|
| Fork | 将流水线复制到你的工作区 | `POST /api/pipelines/{id}/fork` |
| Diff | 比较两条流水线 | `POST /api/pipelines/diff` |
| Share | 创建可共享链接 | `POST /api/pipelines/{id}/share` |
| Import | 从分享链接导入 | `POST /api/pipelines/import` |

## Fork {#fork}

在工作区创建流水线的独立副本。Fork 是完整副本 —— 对原流水线的修改不会影响 fork，反之亦然。

```bash
# API — ownership comes from your session, so no user id is sent
curl -X POST http://localhost:8080/api/pipelines/pipeline-abc/fork

# Response
{
  "forked_id": "pipeline-def",
  "name": "my-analysis (fork)"
}
```

Fork 会记录血缘 —— `forked_from` 字段跟踪源流水线。

## Diff {#diff}

比较两条流水线并查看变更：

```bash
curl -X POST http://localhost:8080/api/pipelines/diff \
  -H "Content-Type: application/json" \
  -d '{"toml_a": "<workflow-a TOML>", "toml_b": "<workflow-b TOML>"}'

# Response
{
  "diffs": [
    {
      "path": "rules",
      "category": "rules",
      "description": "rule \"align\": shell command changed",
      "severity": "info"
    }
  ]
}
```

## Share {#share}

为流水线创建可共享链接：

```bash
curl -X POST http://localhost:8080/api/pipelines/pipeline-abc/share \
  -H "Content-Type: application/json" \
  -d '{"visibility": "link", "expires_in_days": 30}'

# Response
{
  "share_url": "oxo+http://lab.example.com:8080/share/abc123",
  "access_token": "abc123",
  "expires_at": "2026-01-11T00:00:00+00:00"
}
```

**分享 URL 方案**：Web 服务器没有原生 TLS —— 它使用明文 HTTP，TLS 在存在反向代理时终止。因此生成的 URL 反映实际传输方式：默认 `oxo+http://`，只有声明公开 HTTPS 源时才使用 `oxo+https://`：

- 设置 `OXO_FLOW_PUBLIC_URL=https://flows.example.com` 后，分享 URL 变为 `oxo+https://flows.example.com/share/<token>`（声明的 authority 替代本地主机/端口猜测）。这是反向代理部署应使用的设置。
- 此变更前生成的 URL（`oxo+https://…`）仍可工作 —— 导入 API 接受两种方案。

分享**请求**的 `visibility` 字段只接受 `link`（或其别名 `public`）；任何其他值 —— 包括流水线自身的 `workspace` 级别 —— 都会被 `UNSUPPORTED_VISIBILITY` 拒绝，因为分享令牌本质上是一个匿名只读链接。（这与流水线自身的可见性不同，后者见[权限模型](#permissions-model)。）
分享 URL 打开公开只读落地页（见下方[分享落地页](#share-landing-pages)）；程序化使用通过下方[导入 API](#import) 完成。

## Import {#import}

从 `oxo+http://` 或 `oxo+https://` 分享链接导入流水线（导入验证的是令牌，而不是方案）：

```bash
curl -X POST http://localhost:8080/api/pipelines/import \
  -H "Content-Type: application/json" \
  -d '{"url": "oxo+http://lab.example.com:8080/share/abc123"}'

# Response
{
  "pipeline_id": "pipeline-xyz"
}
```

`oxo+` 协议前缀使分享链接明确且无歧义 —— 可粘贴到任何工具中，意图一目了然。其后方案反映分享实际服务方式（默认 `oxo+http://`，声明公开 HTTPS 源时为 `oxo+https://`），导入时两者均接受。

**导入行为**：

- 创建共享流水线的完整副本
- 通过 `forked_from` 记录来源
- 默认将可见性设为 `private`
- 允许导入前检查分享是否过期

## 权限模型 {#permissions-model}

简单的三态可见性模型（`private`、`workspace`、`link`），外加管理员覆盖 —— 由单一服务端谓词（`domains::workflow::visibility::can_read_pipeline`）执行，记录于 [Web API 参考](../reference/web-api.md#visibility-policy)：

| 级别 | 访问权限 |
|-------|--------|
| Private | 仅所有者（或管理员）可查看/编辑 —— 导入流水线的默认值 |
| Workspace | 每个登录用户均可读；仅所有者（或管理员）可写 |
| Link | 无法通过流水线 API 读取；生成的分享令牌授予匿名只读权限 |
| Admin | 可查看全部内容、管理用户 |

没有嵌套 RBAC，没有组层级。简单且透明。

## 分享落地页 {#share-landing-pages}

分享链接（`oxo+http(s)://host:port/share/<token>`）打开公开只读落地页 —— 包含流水线名称/版本、DAG 形状、完整 TOML、所有者、过期时间，以及最近一次终止运行作为来源信息。**查看无需会话**（令牌即授权）。*导入我的工作区*操作会将流水线复制到当前用户账户（需要登录 —— API 强制）。

可见性现在由服务端执行：`private` 流水线仅所有者/管理员可读，`workspace` 流水线所有已认证用户可读（不可写），`link` 流水线只能通过其分享令牌访问。

## 版本历史 {#version-history}

每次保存/更新都会快照上一版流水线内容（最多 50 个修订）。在编辑器 History 选项卡中，可将任何快照载入编辑器或回滚 —— 回滚会保留当前版本为新修订，因此内容绝不会丢失。

## 审计轨迹 {#audit-trail}

每个被审计的改变状态的 API 调用（fork、share、import、run 等）都会由审计中间件记录 —— 被审计的非 GET 请求会进入 `audit_logs`，记录当前用户、方法+路径和结果。只读计算 POST（流水线验证/解析/DAG/Lint/…、数据分析、报告提问/可视化）不会被记录；已保存流水线读取（`diff`/`export`/`search`）、参考基因组发现和数据验证会被记录（best-effort）。通过 `GET /api/audit?days=7` 查看审计日志。
