# DAG 编辑 API {#dag-edit-api}






!!! info "中文翻译说明"
    本页由 coding agent 直接依据英文原文逐页翻译；命令、代码、路径和诊断标识符保持不变。如语义存在疑问，请以英文原文为准；欢迎提交术语或译文修正。

    [阅读英文原文](https://traitome.github.io/oxo-flow/latest/reference/dag-edit-api/)

DAG 编辑 API 支持以编程方式修改工作流 DAG：添加和删除规则、连接和断开依赖，并提供完整的撤销/重做功能。Web UI 的交互式 DAG 编辑器由该 API 驱动。

---

## 概述 {#overview}

DAG Edit 领域（`crates/oxo-flow-web/src/domains/dag/service.rs`）采用**命令队列架构**，每次编辑都会自动执行 TOML 往返转换和验证。每次编辑均分为：

1. **解析**：将当前 TOML 内容解析为 `WorkflowConfig`（门禁：任何修改之前必须能够解析）
2. **应用**：命令就地修改 `toml_edit` 文档，保留注释和格式
3. **验证**：重新解析编辑后的文档，并通过工作流验证流程

*验证*失败的编辑（例如 `depends_on` 引用未知规则等错误级发现）会原子回滚：响应返回 `success: false`，填充 `validation_errors`，并在 `toml_content` 中原样回传调用方**未修改**的输入。因此，采用返回 TOML 的客户端绝不会持有引擎会拒绝的文档。导致编辑后文档无法*解析*的编辑（TOML 语法无效、未知字段或规则名称重复）会以 HTTP `400`（`DAG_EDIT_ERROR`）拒绝，并保留先前状态。被拒绝的编辑不会进入撤销/重做历史。

## 端点 {#endpoint}

所有编辑命令均发送至单一端点，URL 路径中包含流水线 ID：

```
POST /api/pipeline/{id}/command
```

流水线 ID 是撤销/重做栈的逻辑键（与操作身份配对，参见[历史作用域、上限与生命周期](#history-scope-caps-and-lifetime)），无需引用已保存的流水线。

## 命令 {#commands}

所有命令共享通用请求信封。请求体必须包含当前 TOML 内容（`toml_content`）和命令。

> 以下命令对应 v0.11+ 扩展 API：`add_rule` 接受完整规则表，`update_rule` 通过 TOML 表修补任意规则字段（`null` 表示“移除此键”），`rename_rule` 重命名规则并改写对它的所有引用，`update_workflow` 替换顶层节。`update_params` 仍保留为 `update_rule` 的旧版别名。

```json
{
  "toml_content": "<current workflow TOML>",
  "source": "dag_editor",
  "operation": "<command>",
  "payload": { ... }
}
```

`source` 为 `dag_editor`（交互式编辑器）、`chat` 或 `proposal` 之一。`operation` 为 `add_rule`、`remove_rule`、`connect`、`disconnect`、`rename_rule`、`update_rule`/`update_params` 或 `update_workflow` 之一。

### `add_rule` {#add_rule}

向工作流添加新规则。

**载荷：**

| 字段 | 类型 | 必填 | 说明 |
|---|---|---|---|
| `rule` | 表 | 是（完整形式） | 完整规则表——工作流格式中的任意规则字段（input、output、shell、environment、resources、envvars、when、retries、tags 等） |
| `name` / `shell` | 字符串 | 否（旧版形式） | 为兼容而保留的旧版最简结构 |

**示例（完整形式）：**

```json
{
  "toml_content": "<current workflow TOML>",
  "source": "dag_editor",
  "operation": "add_rule",
  "payload": {
    "rule": {
      "name": "fastp_trim",
      "description": "Trim adapters",
      "input": ["raw/{sample}_R1.fastq.gz", "raw/{sample}_R2.fastq.gz"],
      "output": ["trimmed/{sample}_R1.fastq.gz"],
      "shell": "fastp --in1 {input[0]} --out1 {output[0]}",
      "environment": {"conda": "envs/fastp.yaml"},
      "resources": {"threads": 8, "memory": "16G"}
    }
  }
}
```

**结果：** 新规则追加至规则列表，核心解析验证字段集合（未知字段会以解析错误拒绝）。

---

### `remove_rule` {#remove_rule}

删除规则及其所有引用。

**载荷：**

| 字段 | 类型 | 必填 | 说明 |
|---|---|---|---|
| `name` | 字符串 | **是** | 要删除的规则名称 |

**示例：**

```json
{
  "toml_content": "<current workflow TOML>",
  "source": "dag_editor",
  "operation": "remove_rule",
  "payload": { "name": "obsolete_step" }
}
```

**结果：** 规则从规则列表中移除。其他规则中引用该规则的所有 `depends_on` 条目会自动清理。

---

### `connect` {#connect}

在两条规则之间添加显式依赖边。

**载荷：**

| 字段 | 类型 | 必填 | 说明 |
|---|---|---|---|
| `from` | 字符串 | **是** | 上游规则名称（先运行） |
| `to` | 字符串 | **是** | 下游规则名称（在 `from` 之后运行） |

**示例：**

```json
{
  "toml_content": "<current workflow TOML>",
  "source": "dag_editor",
  "operation": "connect",
  "payload": { "from": "fastqc", "to": "trim_reads" }
}
```

**结果：** `"fastqc"` 加入 `trim_reads` 的 `depends_on` 列表。依赖已存在时命令幂等（不重复添加）。目标规则不存在、`from` 等于 `to`，或该边会闭合环（包括与文件推断边共同形成的环：输出→输入匹配加手绘边）时返回错误。自连接和环连接在修改文档前即被拒绝，因此工作流保持有效。

---

### `disconnect` {#disconnect}

删除两条规则之间的显式依赖边。

**载荷：**

| 字段 | 类型 | 必填 | 说明 |
|---|---|---|---|
| `from` | 字符串 | **是** | 上游规则名称 |
| `to` | 字符串 | **是** | 下游规则名称 |

**示例：**

```json
{
  "toml_content": "<current workflow TOML>",
  "source": "dag_editor",
  "operation": "disconnect",
  "payload": { "from": "fastqc", "to": "trim_reads" }
}
```

**结果：** `"fastqc"` 从 `trim_reads` 的 `depends_on` 列表移除。基于文件的依赖（由输入/输出匹配推断）**不受影响**——connect/disconnect 仅管理显式 `depends_on` 条目。

---

### `rename_rule` {#rename_rule}

重命名规则并改写对它的所有引用。

**载荷：**

| 字段 | 类型 | 必填 | 说明 |
|---|---|---|---|
| `name` | 字符串 | **是** | 当前规则名称 |
| `new_name` | 字符串 | **是** | 新规则名称（必须唯一；适用通常的规则名字符集） |

**示例：**

```json
{
  "toml_content": "<current workflow TOML>",
  "source": "dag_editor",
  "operation": "rename_rule",
  "payload": { "name": "fastqc", "new_name": "fastqc_qc" }
}
```

**结果：** 就地改写规则的 `name` 键（保留该行行尾注释），所有指向旧名称的 `depends_on` 条目、`extends` 引用和 `scatter.gather` 目标均改指新名称。改为已有规则名称会以解析错误失败；未知 `name` 返回 `Rule '<name>' not found`。

---

### `update_rule` {#update_rule}

更新现有规则的任意字段。

**载荷：**

| 字段 | 类型 | 必填 | 说明 |
|---|---|---|---|
| `name` | 字符串 | **是** | 要更新的规则名称 |
| `patch` | 表 | **是** | 要替换的规则字段。嵌套表（`resources`、`environment`、`envvars`）整体替换——须发送完整子对象。`null` 值移除此键（例如移除环境） |

**示例：**

```json
{
  "toml_content": "<current workflow TOML>",
  "source": "dag_editor",
  "operation": "update_rule",
  "payload": {
    "name": "bwa_align",
    "patch": {
      "shell": "bwa-mem2 mem -t {threads} {config.reference} {input} | samtools sort -o {output}",
      "input": ["raw/{sample}_R1.fastq.gz", "raw/{sample}_R2.fastq.gz"],
      "resources": {"threads": 32, "memory": "64G"},
      "retries": null
    }
  }
}
```

**结果：** 修补键替换规则字段；所有未修补字段均保留。`update_params`（`{name, threads, shell}`）仍保留为旧版别名。

### `update_workflow` {#update_workflow}

修补顶层 TOML 节（`workflow`、`config`、`defaults` 等）。`null` 移除键；对已是表的键施加对象修补时合并入该表（保留注释）；其他情况整体替换。

```json
{
  "toml_content": "<current workflow TOML>",
  "source": "dag_editor",
  "operation": "update_workflow",
  "payload": {
    "patch": {"workflow": {"name": "renamed", "version": "0.37.0", "description": "d"}}
  }
}
```

---

## 撤销与重做 {#undo-redo}

DAG 编辑 API 为每对**(操作身份、流水线 ID)**维护一个撤销/重做栈，深度与流水线数量有明确上限（参见[历史作用域、上限与生命周期](#history-scope-caps-and-lifetime)）。

### `undo` {#undo}

撤销上次编辑，恢复先前的 TOML 状态。

```
POST /api/pipeline/{id}/undo
Content-Type: application/json

{"toml_content": "<the client's current TOML>"}
```

请求**必须**携带 JSON 请求体，且 `toml_content` 设为调用方当前 TOML 状态。仅当撤销栈顶转换的结果状态与该内容完全一致时，才应用此转换。

失败代码（均失败关闭——不产生编辑，也不消耗历史）：

| 状态 | 代码 | 含义 |
|---|---|---|
| 409 | `EDIT_HISTORY_UNAVAILABLE` | 此身份/流水线没有历史——尚未发生首次编辑，或栈因服务器重启或 LRU 淘汰而丢失。`suggestion` 提示调用方重新应用更改。 |
| 409 | `EDIT_HISTORY_STALE` | 历史存在，但提供的 `toml_content` 不是记录历史的栈顶（客户端过期或存在竞争）。 |
| 404 | `NO_UNDO` | 历史存在，但所有已记录编辑均已撤销。 |

返回 `{ "toml_content": "<previous TOML>" }`，即上次编辑*之前*的状态。

### `redo` {#redo}

重新应用上次撤销的编辑。

```
POST /api/pipeline/{id}/redo
Content-Type: application/json

{"toml_content": "<the client's current TOML>"}
```

契约与 `undo` 相同：必须提供 JSON 请求体，`toml_content` 必须匹配当前状态（上次撤销的结果）。失败代码相同：`409 EDIT_HISTORY_UNAVAILABLE`、`409 EDIT_HISTORY_STALE`，以及历史存在但无已撤销编辑时的 `404 NO_REDO`。

**注意：** 撤销后执行新编辑会清空重做栈（标准撤销/重做语义）。

### 历史作用域、上限与生命周期 {#history-scope-caps-and-lifetime}

定义于 `crates/oxo-flow-web/src/domains/dag/service.rs`：

- **作用域**——栈以操作身份*和*流水线 ID 为键。身份是认证中间件为请求解析出的 `users.id`（会话或 API 密钥）；个人模式没有认证中间件，因此所有请求均回退至 `default` 伪用户。两个身份编辑同一流水线 ID 时拥有独立栈：彼此不能查看或撤销对方的编辑。
- **深度上限**——`MAX_EDIT_HISTORY_DEPTH` = 每栈 **50** 次转换。超过上限继续压栈会丢弃最旧转换，因此最多可回溯 50 次编辑。
- **流水线上限**——`MAX_EDIT_HISTORY_PIPELINES` = 全进程 **256** 个栈。为新（身份、流水线）对记录编辑时，淘汰最近最少使用的栈。
- **生命周期**——历史仅存在于内存，不持久化。服务器重启（或 LRU 淘汰）会清空栈，后续 `undo`/`redo` **失败关闭**，返回 `409 EDIT_HISTORY_UNAVAILABLE` 及修复建议。绝不会静默空操作，也绝不会在服务器已无历史可依的文档上应用编辑。

---

## 响应格式 {#response-format}

所有编辑命令均返回 `DagEditResponse`：

```json
{
  "success": true,
  "toml_content": "[workflow]\nname = \"...\"\n...",
  "validation_errors": []
}
```

| 字段 | 类型 | 说明 |
|---|---|---|
| `success` | 布尔值 | 验证通过时为 `true`（无硬错误） |
| `toml_content` | 字符串 | 编辑后的完整工作流 TOML |
| `validation_errors` | 字符串数组 | 验证**错误**级消息（缺少描述等 lint 警告单独收集，不属于此响应） |

验证失败时，`success` 为 `false`，`validation_errors` 被填充，编辑**原子回滚**：`toml_content` 原样回传调用方未修改的输入（参见[概述](#overview)）。被拒绝的编辑不会进入撤销/重做历史。

格式错误的命令（未知操作、缺少必需载荷字段（如规则 `name`）、`update_rule` 目标规则不存在，或 `connect`/`disconnect`/`update_params` 目标规则不存在）以 HTTP `400` 和代码 `DAG_EDIT_ERROR` 拒绝；编辑不会应用。结果文档无法再解析为工作流（TOML 语法无效、未知字段、规则名称重复）的编辑同样处理。

---

## 重要说明 {#important-notes}

- **基于文件的边通过 `update_rule` 重新连线，而非 `connect`/`disconnect`。** `connect`/`disconnect` 命令仅管理 `depends_on` 条目。基于文件的依赖（由输入/输出匹配推断）由规则的 `input` 和 `output` 字段控制：`update_rule` 像修补其他字段一样修补它们，因此编辑规则的 `input`（或 `output`）列表就是编辑 API 添加或移除隐式边的方式。没有专门的边命令——改变规则读取内容的编辑会同时改变推断边。
- **所有编辑均经过验证。** 编辑 API 在每条命令后运行完整工作流验证流程。验证发现（如 `depends_on` 条目命名未知规则）在 `validation_errors` 中返回，`success: false`，编辑原子回滚——`toml_content` 原样回传调用方未修改的输入，撤销/重做历史不变。破坏解析的编辑（TOML 语法无效、未知字段、规则名称重复）改为以 HTTP `400` 拒绝。环检测**确实**属于编辑验证路径：`validate_format` 每次编辑都用解析后的配置值构建 DAG，因此通过 `depends_on` 编辑引入的环会立即表现为 `success: false`，并在 `validation_errors` 中显示 `DAG error:`（[E006](./glossary.md#diagnostic-codes)）消息（编辑原子回滚）。参见 [DAG 引擎](./dag-engine.md)。
- **TOML 往返转换保留格式。** 编辑就地修改已解析的 TOML 文档（`toml_edit`），因此作者的注释和格式在每次编辑后均保留；文档绝不会通过规范化的 `format::format_workflow` 重新序列化。
- **撤销/重做位于内存、按身份限定且有界。** 栈以（操作身份、流水线 ID）为键，每栈最多 50 次转换，全进程最多 256 个栈（LRU），仅在服务器进程存活期间有效。重启后不持久化；重启后的撤销/重做失败关闭，返回 `409 EDIT_HISTORY_UNAVAILABLE`（参见[历史作用域、上限与生命周期](#history-scope-caps-and-lifetime)）。

---

## 另请参见 {#see-also}

- [DAG 引擎](./dag-engine.md)——如何构建和验证 DAG
- [工作流格式](./workflow-format.md)——规则字段参考
- [Web API](./web-api.md)——REST 端点文档
- [Web 系统架构](./web-system-architecture.md)——编辑 API 如何融入 Web UI
