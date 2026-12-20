# oxo-flow 知识库 {#oxo-flow-knowledge}







!!! info "中文翻译说明"
    本页由 coding agent 直接依据英文原文逐页翻译；命令、代码、路径和诊断标识符保持不变。如语义存在疑问，请以英文原文为准；欢迎提交术语或译文修正。

    [阅读英文原文](https://traitome.github.io/oxo-flow/latest/commands/knowledge/)

从命令行查询嵌入式知识库——只读。

## 用法 {#usage}

```
oxo-flow knowledge <ACTION> [--format <FORMAT>]
```

## 描述 {#description}

`oxo-flow knowledge` 通过确定性的、便于脚本使用的 CLI 暴露与 AI 代理工具相同的数据面。数据随二进制文件一同提供（无需网络访问，无需配置），并由定时知识刷新流水线更新（参见[嵌入式知识新鲜度](../reference/ai-cli.md#embedded-knowledge-freshness)）。

提供四个操作：

- `search <query>` — 跨来源统一搜索 Bioconda CLI 工具、注册表（nf-core 模块 + 商业工具 + bio.tools 叠加层）以及嵌入式流水线技能。
- `get <kind> <name>` — 精确获取一条记录（不区分大小写）。`kind` 是以下之一：`tool`（Bioconda）、`module`（注册表：nf-core / 商业 / bio.tools）、`skill`（流水线技能；名称带有 `bio-` 前缀，例如 `bio-gatk-variant-calling`），或 `doc`（完整的 SKILL.md 协议文档；名称通过 pipeline-graph 节点 ID 进行桥接）。
- `list <what>` — 嵌入式索引：`docs`（技能文档 ID）或 `domains`（带记录计数的技能领域）。
- `stats` — 按来源统计的记录计数及新鲜度（超过陈旧窗口的自动生成来源会被标记），外加实时记录计数。

JSON 是默认输出（stdout 上机器可读，键顺序稳定）；`--format text` 打印 AI 工具层所见的相同人类可读摘要。

## 选项 {#options}

| 选项 | 描述 |
|--------|-------------|
| `--format <FORMAT>` | `json`（默认）或 `text` |
| `-v, --verbose` | 启用详细（调试级别）日志记录 |
| `--quiet` | 抑制信息性输出——省略版本横幅；查询结果、错误和警告不受影响（已验证：使用 `--quiet` 时输出逐字节相同） |
| `--no-color` | 禁用彩色输出 |
| `--json` | 为与其他命令保持一致而接受；每个命令的输出由 `--format` 控制 |

## 示例 {#examples}

```bash
# Cross-source search
oxo-flow knowledge search "variant calling"
oxo-flow knowledge search samtools --format text

# Exact fetch
oxo-flow knowledge get tool samtools
oxo-flow knowledge get module fastqc
oxo-flow knowledge get skill bio-gatk-variant-calling
oxo-flow knowledge get doc variant-calling

# Indexes and freshness
oxo-flow knowledge list domains
oxo-flow knowledge list docs
oxo-flow knowledge stats
```

## 输出 {#output}

`stats`（JSON）将嵌入式元数据部分（每个来源的 name、count、generated_at、auto、stale）与实时解析计数分组显示：

```json
{
  "command": "knowledge",
  "action": "stats",
  "sources": [
    {
      "name": "bioconda_tools",
      "count": 6667,
      "generated_at": "2026-11-01T04:12:31Z",
      "auto": true,
      "stale": false
    }
  ],
  "live_counts": {
    "bioconda_tools": 6667,
    "registry": 4083,
    "skills": 562,
    "skill_docs": 77,
    "graph_nodes": 543,
    "graph_edges": 1187
  }
}
```

`get tool samtools --format text` 打印 AI 工具层所见的记录（`L`/`M` 是 linux-64 和 osx-64 的 bioconda 平台代码）：

```text
samtools 1.25 — Tools for dealing with SAM, BAM and CRAM files
platforms: L, M
```

## 说明 {#notes}

- 该命令为只读，且从不访问网络：所有数据均在构建时由 `crates/oxo-flow-ai/src/knowledge/` 嵌入。
- 示例中的记录计数仅作示意——请查看 `knowledge stats` 以获取你所用构建中的值。
- 同一份数据为 AI 工具（`lookup_tool`、`lookup_skill`、`lookup_pipeline`、`lookup_doc`）提供支持；CLI 的存在是为了让人类和脚本无需调用 AI 提供商即可查询它。
- 精确获取失败时以非零状态退出，并给出指向最接近的索引操作的诊断信息。
