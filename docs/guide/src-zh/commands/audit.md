# oxo-flow 审计 {#oxo-flow-audit}







!!! info "中文翻译说明"
    本页由 coding agent 直接依据英文原文逐页翻译；命令、代码、路径和诊断标识符保持不变。如语义存在疑问，请以英文原文为准；欢迎提交术语或译文修正。

    [阅读英文原文](https://traitome.github.io/oxo-flow/latest/commands/audit/)

离线验证导出的审计链。无需访问数据库，也无需访问网络——该命令会重新检查你已持有的字节。

## 用法 {#usage}

```
oxo-flow audit verify [OPTIONS] <EXPORT>
```

## 描述 {#description}

`oxo-flow audit verify` 用于验证由 Web API 的 `GET /api/audit/chain/export` 生成的 `oxo-flow.audit-chain/v1` 文档（参见 [Web API 参考](../reference/web-api.md)）。
Web 服务器维护其审计轨迹的仅追加、SHA-256 哈希链副本。每个事件都链接到其前驱；单行 head 记录链的当前末端。导出内容嵌入 head、每个链事件以及当前的 `audit_logs` 快照。

验证器会重新计算每个哈希，并检查四项内容：

1. **链完整性**——每个事件都带有预期的、从 1 开始的 `seq`，链接到其前驱的 `hash`（第一个事件链接到由 64 个零组成的创世哈希），并且其哈希与存储的 `hash` 一致。
2. **Head**——head 等于最后一个事件（空链时为创世值），可用于发现截断以及被替换或重写的链。
3. **审计行一致性**——每条链记录都与具有相同 id 的 `audit_logs` 行匹配（用户、操作、目标、结果、元数据、时间戳），可发现被删除或被修改的行。
4. **未入链行**——比链起始时间更新、且没有对应链事件的 `audit_logs` 行会被报告为插入。早于第一个链事件的行在链建立之前就已存在（迁移不会回填历史），因此会被接受。

篡改会作为**发现项**报告，而不是导致崩溃：命令会打印每一项发现，并以非零状态退出。`--json` 文档适用于自动化门禁。

## 退出码 {#exit-codes}

| 代码 | 含义 |
|------|---------|
| `0` | 导出内容验证通过：所有哈希、链接、head 和审计行均一致 |
| `2` | 导出内容结构有效，但**无效**——存在一项或多项发现（事件/行被删除、重排、插入或修改，阶段重复，创世值错误，链被截断） |
| `4` | 输入格式错误、不可读，或不是 `oxo-flow.audit-chain/v1` 文档；错误码为 `AUDIT_EXPORT_INVALID` |

## 选项 {#options}

| 选项 | 描述 |
|--------|-------------|
| `-v, --verbose` | 启用详细（调试级别）日志记录 |
| `--quiet` | 禁止显示版本横幅 |
| `--no-color` | 禁用彩色输出 |
| `--json` | 将机器可读的验证文档输出到 stdout |

## 示例 {#examples}

```bash
# Export the chain from a running server (admin credentials in team/HPC mode)
curl -fsS -H "Authorization: Bearer $TOKEN" \
  http://127.0.0.1:8080/api/audit/chain/export > audit-chain.json

# Verify it offline — deterministic, no database required
oxo-flow audit verify audit-chain.json

# Machine-readable verdict for a CI gate
oxo-flow audit verify --json audit-chain.json
```

## 输出 {#output}

有效导出：

```
Audit chain valid: 128 event(s), head seq 128 — all hashes and audit rows agree
```

无效导出（退出码 2）：

```
Audit chain INVALID: 1 finding(s) across 128 event(s), head seq 128
  [MISSING_LOG_ROW] seq 96: audit_logs row '5b7d0c81-…' is missing (deleted after chaining)
```

`--json`（无论有效还是无效）会输出一个文档：

```json
{
  "command": "audit verify",
  "file": "audit-chain.json",
  "format": "oxo-flow.audit-chain/v1",
  "ok": false,
  "events": 128,
  "head": {"hash": "…", "seq": 128},
  "findings": [
    {"code": "MISSING_LOG_ROW", "seq": 96, "message": "audit_logs row '5b7d0c81-…' is missing (deleted after chaining)"}
  ]
}
```

格式错误的输入会输出（退出码 4）：

```json
{
  "command": "audit verify",
  "file": "bad.json",
  "ok": false,
  "error": {"code": "AUDIT_EXPORT_INVALID", "message": "not a valid audit-chain export: …"}
}
```

## 发现项代码 {#finding-codes}

| 代码 | 检测内容 |
|------|---------|
| `SEQ_MISMATCH` | 事件被删除、重复或重排（position ≠ seq） |
| `PREV_HASH_MISMATCH` | 链接断开（重排、插入、删除） |
| `HASH_MISMATCH` | 事件被修改，其字段的哈希不再等于存储的哈希 |
| `DUPLICATE_PHASE` | 同一个 `(audit_id, phase)` 出现两次 |
| `INVALID_PHASE` | 事件阶段不是 `pending`/`success`/`failure` |
| `CONFLICTING_TERMINAL` | 同一个审计 id 同时带有 `success` 和 `failure` |
| `HEAD_MISMATCH` | 链被截断或被替换（head ≠ 最后一个事件） |
| `GENESIS_MISMATCH` | 第一个事件未链接到创世值，或空链的 head 不是创世值 |
| `MISSING_LOG_ROW` | 已入链的审计 id 没有对应的 `audit_logs` 行（已删除） |
| `LOG_MISMATCH` | `audit_logs` 行不再与其链记录匹配 |
| `UNCHAINED_LOG_ROW` | 在链起始之后写入的日志行没有对应的链事件 |
| `DUPLICATE_LOG_ID` | 快照中同一个审计 id 出现两次 |

## 验证不能证明什么 {#what-verification-does-not-prove}

该链是一种**本地完整性**机制，而不是签名。拥有整个数据库写权限的操作者可以一致地重写每个事件和 head；这种重写仍会通过此验证器。链的价值来自将实时数据库与你已经持有的导出内容（已归档、复制到主机外，或附加到变更记录中）进行比较：整体重写无法追溯性地更改该副本。本机制不声称提供外部公证、法律合规性或保密性。

验证器只能检查带有 head 的文档。服务器端缺失或删除 `audit_chain_head` 行属于结构性故障，而不是离线发现项：Web 验证端点会以失败关闭方式返回 `500 DB_ERROR`（经审计的写入也会失败），而缺少 `head` 字段的导出文档属于格式错误的输入（`AUDIT_EXPORT_INVALID`，退出码 4）。

当用户账户被删除时，审计行也会被删除（`ON DELETE
CASCADE`），而链事件不可变。此时验证会针对这些行报告 `MISSING_LOG_ROW`——这是一个有意为之、可供审查的信号，表明可变轨迹缩小了；应将其与账户删除审计记录关联起来。
