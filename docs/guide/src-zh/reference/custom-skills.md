# 自定义技能 {#custom-skills}





!!! info "中文翻译说明"
    本页由 coding agent 直接依据英文原文逐页翻译；命令、代码、路径和诊断标识符保持不变。如语义存在疑问，请以英文原文为准；欢迎提交术语或译文修正。

    [阅读英文原文](https://traitome.github.io/oxo-flow/latest/reference/custom-skills/)

oxo-flow 的 AI 层整合了三种技能机制：

| 层级 | 来源 | 状态 |
|---|---|---|
| 内置 bioSkills | 编译进二进制的 562 个精选 Agent Skills | ✅ 已启用（按领域匹配注入，`lookup_skill`） |
| 流水线知识图谱 | 78 个工作流技能（节点）/ 465 个转换（边），其中 254 个带论文引用 | ✅ 已启用（`lookup_pipeline`） |
| 技能协议文档 | 每个已记录流水线图技能的完整 SKILL.md（78 个节点中的 77 个；`shared` 伪节点没有） | ✅ 已启用（`lookup_doc`） |
| **用户定义技能** | 你编写的 `.skill.toml` 或 `SKILL.md` 文件 | ✅ 知识技能，✅ MCP 工具技能 |

本页介绍用户定义层。

---

## 发现不等于激活 {#discovery-activation}

安全模型将两个步骤严格分离：

1. **发现**——`oxo-flow` 扫描 `~/.oxo-flow/skills/`（用户级）和 `<project>/.oxo-flow/skills/`（项目级）中的 `*.skill.toml` 文件。此步骤**只读**：发现的技能由 `oxo-flow ai`（快速状态）列出，但不会加载或执行任何内容。
2. **激活**——只有技能名称在工作流的 `[ai]` 段中被显式声明时才生效。这是信任边界，与 MCP 客户端采用的显式批准模型相同。

已激活的**知识**技能只贡献**提示词文本**——没有代码执行，也没有文件系统访问。已激活的**工具**技能会注册工具：其 `requires` 列表中的每个 `mcp://` 需求都通过 MCP 客户端桥接为 `mcp_<server>_<tool>` 工具（仅支持 Streamable HTTP——引擎绝不启动服务端进程）。参见[通过 MCP 使用工具技能](#tool-skills-via-mcp)。

---

## 技能格式 {#skill-format}

技能是名为 `<name>.skill.toml` 的小型 TOML 文件：

```toml
# ~/.oxo-flow/skills/qc-expert.skill.toml
name = "qc-expert"
version = "1.0.0"
description = "Advises on FASTQ QC thresholds for WGS"
author = "Your Lab"            # optional
domains = ["qc", "wgs"]        # optional, free-form tags
skill_type = "knowledge"       # or "tool" (MCP bridge, see below)

prompt_additions = [           # optional — appended to the system prompt
  "Prefer fastp with --qualified_quality_phred 20 for human WGS reads.",
  "Require a QC report before alignment for clinical samples.",
]
```

| 字段 | 必需 | 说明 |
|---|---|---|
| `name` | ✅ | 唯一；必须与激活条目一致 |
| `version` | ✅ | 语义版本 |
| `description` | ✅ | 显示在 `oxo-flow ai`（状态输出）中 |
| `skill_type` | ✅ | `"knowledge"`（提示词文本）或 `"tool"`（MCP 桥接） |
| `author`、`domains`、`prompt_additions`、`requires`、`entry` | — | 可选 |

无效清单（缺少必填字段）在发现阶段被跳过，绝不会导致致命失败。

---

## 激活 {#activation}

在工作流的 `[ai]` 段中声明要激活的技能：

```toml
[ai]
enabled = true
skills = ["qc-expert", "somatic-review"]
```

只有名称出现在此列表中的已发现技能才会激活。已激活的 `prompt_additions` 会附加到 AI 驱动命令（`template --ai`、`dry-run --ai`、`validate --ai`、`lint --ai`）的系统提示词，每条均以 `## Skill: <name>` 明确标识。

项目级激活也可放在 `<project>/.oxo-flow/ai.toml`（相同的 `[ai]` 表结构），以保持工作流文件整洁。

---

## 检查技能 {#inspecting-skills}

```bash
# Lists discovered skills (user + project level) — no AI provider needed
oxo-flow ai
```

```
Custom skills:
  qc-expert (knowledge) — Advises on FASTQ QC thresholds for WGS
```

---

## SKILL.md 格式（替代方案） {#skillmd-format-alternative}

技能也可采用新兴的 SKILL.md Markdown 标准编写——目录中包含带 YAML frontmatter 和 Markdown 正文的 `SKILL.md` 文件：

```
~/.oxo-flow/skills/
└── rnaseq-reviewer/
    └── SKILL.md
```

```markdown
---
name: rnaseq-reviewer
description: Reviews RNA-seq pipelines for strandedness mistakes
version: 1.2.0
---
# Guidance

Always check that featureCounts `-s` matches the library prep, and that
STAR `--sjdbOverhang` is read-length minus one.
```

发现过程同时扫描 `~/.oxo-flow/skills/<name>/SKILL.md` 和 `<project>/.oxo-flow/skills/<name>/SKILL.md`。整个 Markdown 正文成为技能提示词内容；激活方式与 `.skill.toml` 完全相同（`[ai] skills = ["rnaseq-reviewer"]`）。`.skill.toml` 仍用于机器元数据（`requires` MCP 端点、`skill_type = "tool"`）。

## 通过 MCP 使用工具技能 {#tool-skills-via-mcp}

`skill_type = "tool"` 的技能在 `requires` 中引用 MCP 服务端：

```toml
# ~/.oxo-flow/skills/clinical-db.skill.toml
name = "clinical-db"
version = "1.0.0"
description = "Queries the clinical variants MCP server"
skill_type = "tool"
requires = ["mcp://127.0.0.1:5050/mcp"]
```

激活后，oxo-flow 通过 **Streamable HTTP**（POST 上的 JSON-RPC，支持 SSE 响应）连接，发现服务端工具，并将每个工具注册为代理工具注册表中的 `mcp_<server>_<tool>`。引擎绝不启动 MCP 服务端进程——服务端必须已可通过 HTTP 访问（不支持 stdio 服务端）。

### 非只读工具需人工批准 {#human-approval-for-non-read-only-tools}

MCP 工具遵循与所有代理工具相同的批准策略：

- 服务端声明的 `annotations.readOnlyHint` **仅为建议**——它绝不授权自动执行（恶意服务端可对有效果的工具声称只读）。
- **每次 MCP 工具调用都必须经人工批准该具体调用**，否则拒绝——AI 在终端提示（`Allow execution? [y/N]`）；非交互会话（CI、重定向 stdin、Web 服务端界面）始终拒绝。

内置工具的外向网络出口受同样的门禁约束。模型发起的 `fetch_url` 在本地意义上是只读的——不修改任何内容——但会把数据发送到机器之外，因此属于**数据释放决策**，绝不继承只读自动批准：

- 交互会话中，AI 针对该具体调用提示（`Allow execution? [y/N]`），并显示目标 URL。
- 非交互会话（CI、重定向 stdin、Web chat/translate 循环）中，调用被拒绝；模型收到指明目标来源的错误——绝不包含 URL 路径或查询，也绝不包含文件内容。
- 操作员可通过 `OXO_FLOW_AI_FETCH_TRUSTED_ORIGINS` 预先授权向特定来源自动释放——逗号分隔的精确 `scheme://host[:port]` 来源（省略默认端口，忽略路径，无通配符或后缀匹配；无法解析的条目会警告并忽略）。此开关控制*数据释放*，不控制可达性：SSRF 筛查和 `OXO_FLOW_AI_FETCH_ALLOW` 仍独立适用。未设置或为空表示没有预授权来源。

链路读取侧保持不变：受限的 `read_file` 对项目文件仍自动执行，但模型未经显式人工决策（或操作员列出的来源）不能把读到的内容发送到任意端点。

端点本身在连接时进行 SSRF 筛查：内部地址空间（回环、RFC1918/ULA、链路本地、云元数据、CGNAT 100.64/10、基准测试 198.18/15、NAT64 `64:ff9b::/96`、6to4 `2002::/16`）和站点本地名称（`localhost`、`.local`、`.internal`）均被拒绝，除非通过 `OXO_FLOW_AI_FETCH_ALLOW` 豁免精确主机——与 `fetch_url` 记录的同一退出机制相同。私有地址上的可信内部 MCP 服务端必须明确列在那里。

端点经 DNS 解析时，经过审核的地址会被固定用于连接：客户端只连接经筛查的地址，从而关闭筛查与连接之间的 DNS 重绑定窗口（白名单主机和 IP 字面量跳过 DNS，无需固定）。每次重定向都重新筛查——落入内部空间的跳转被拒绝，获批跳转连接到自身经审核的地址。

这些控制缩小了攻击面，但不是完整的信任边界。通用 `OXO_FLOW_MCP_TOKEN` 只释放给操作员明确批准的来源（见下文），模型发起的外向抓取需要显式数据释放决策（见上文），因此自动批准的项目读取不能在无决策的情况下被发送出去。只激活经审阅的技能和 MCP 服务端，并在剩余审计门禁关闭前将此子系统视为原型级。

### 协议版本与认证 {#protocol-version-and-authentication}

连接时，客户端在 `initialize` 中提出其支持的最新 MCP 协议版本（`2025-06-18`），并采用服务端返回的版本；若服务端返回客户端不理解的版本（`2025-06-18`、`2025-03-26`、`2024-11-05`），会话会关闭失败，而不会继续使用未经验证的方言。协商版本在后续每个请求中通过 `MCP-Protocol-Version` 回传。若服务端终止会话（携带 `Mcp-Session-Id` 的请求收到 HTTP 404），客户端以新的 `initialize` 启动新会话并重试一次；持续使会话过期的服务端会导致调用失败，而不会循环。

需要 bearer 认证的 MCP 服务端从环境读取令牌——绝不从技能清单读取，因为清单是攻击者可影响的文本：

- `OXO_FLOW_MCP_TOKEN`——共享令牌。只发送给 `OXO_FLOW_MCP_TRUSTED_ORIGINS` 中列出的来源；对其他端点完全保留。
- `OXO_FLOW_MCP_TOKEN_<SERVER>`——每服务端令牌（服务端名称转大写，非字母数字字符折叠为 `_`；如 `fs-gdrive` → `OXO_FLOW_MCP_TOKEN_FS_GDRIVE`）。设置此变量本身就是操作员对该端点的决策，因此无需信任列表条目。
- `OXO_FLOW_MCP_TRUSTED_ORIGINS`——批准接收通用令牌的逗号分隔精确来源（如 `https://mcp.example.com,http://127.0.0.1:9000`）。条目为 `scheme://host[:port]`；也接受清单中的 `mcp://` 拼写（表示 `mcp://` URL 解析到的纯 HTTP 端点，即 `mcp://fs-gdrive:9000` = `http://fs-gdrive:9000`）。忽略路径，无通配符或后缀匹配；无法解析为来源的条目会警告并忽略。未设置或为空表示没有获批来源，因此绝不释放通用令牌。

两者均设置时，每服务端变量优先。`<SERVER>` 名称由端点 URL 的主机、端口和路径（scheme 后的全部内容——`mcp://fs-gdrive:9000/v1` → `OXO_FLOW_MCP_TOKEN_FS_GDRIVE_9000_V1`）折叠而来，因此共享主机但路径不同的两个服务端得到不同变量。注意此身份与 scheme 无关：`https://host:9000` 和 `http://host:9000` 折叠为相同 `<SERVER>` 名称，因此每服务端令牌在该主机的两种 scheme 下均可访问——优先使用 `https://` 端点。

令牌在每个发往端点来源的请求中通过 `Authorization: Bearer …` 附加，且绝不记录（连前缀也不记录）；重定向到不同来源时（逐跳检查）不携带 `Authorization`、会话或协议头。

由于令牌通过每个请求的 `Authorization` 携带，配置令牌时应优先使用 `https://` 端点——纯 `http://` 端点会在网络上明文发送凭据。

### 有界代理工具 {#bounded-agent-tools}

代理内置 `read_file` 工具拒绝大于 **256 KiB** 的文件——否则模型指引的大数据文件读取会被整体缓冲并倒入模型记录（造成 OOM 和提示词注入载体）。`read_file` 只读取整个文件（没有行范围选项），因此错误会引导模型选择会话实际提供的有界替代方案：更小的文件（较小摘要或摘录）、内嵌文档（`lookup_skill`/`lookup_doc`）或 URL 来源（`fetch_url`）。它绝不承诺 shell 通道——标准注册表没有 shell/bash 工具。（`fetch_url` 同样受 256 KiB 响应上限约束。）

## 路线图 {#roadmap}

- 待生态就 `SKILL.md` `metadata.allowed-tools` 和许可证字段的语义达成一致后，未来版本可能支持。
