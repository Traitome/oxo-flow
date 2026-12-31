# VS Code 扩展 {#vs-code-extension}

!!! info "中文翻译说明"
    本页由 coding agent 直接依据英文原文逐页翻译；命令、代码、路径和诊断标识符保持不变。如语义存在疑问，请以英文原文为准；欢迎提交术语或译文修正。

    [阅读英文原文](https://oxo-flow-docs.invalid/latest/reference/vscode-extension/)

oxo-flow 提供官方 VS Code 扩展（发布者 [`traitome`](https://marketplace.visualstudio.com/publishers/traitome)，扩展 ID `traitome.oxo-flow`），将 VS Code 变为 `.oxoflow` 流水线完整编辑器：智能语法、Schema 驱动补全、后台诊断、规范化格式化和一键访问 CLI 生命周期。

扩展位于 [`editors/vscode/`](https://github.com/Traitome/oxo-flow/tree/main/editors/vscode)，与引擎同步发行：每个 oxo-flow 发行版均向 GitHub Release 附加同版本 VSIX（带 `.sha256` 校验和），并发布至 [Open VSX](https://open-vsx.org/)。

!!! note "关于 VS Code Marketplace"

    CI 向两个市场发布扩展——[VS Code Marketplace](https://marketplace.visualstudio.com/items?itemName=traitome.oxo-flow)（`VSCE_PAT`，自 v0.23.0（2026-10-03）上线）和 [Open VSX](https://open-vsx.org/)（`OVSX_PAT`）——覆盖各种 VS Code 变体：

    1. **VS Code Marketplace**——标准 VS Code 默认搜索。
    2. **Open VSX**——VSCodium、Cursor、Windsurf 和多数 fork 默认搜索；同样使用 `traitome.oxo-flow` ID。
    3. **离线 VSIX**——下载发行产物并用一条命令安装（见下文）；适用于标准 VS Code 和任何 fork。

## 安装 {#install}

=== "Open VSX（fork 推荐）"

    VSCodium / Cursor / Windsurf 和多数 VS Code fork 默认搜索
    [Open VSX](https://open-vsx.org/extension/traitome/oxo-flow)——
    像其他扩展一样从扩展视图安装，或：

    ```bash
    codium --install-extension traitome.oxo-flow
    ```

=== "离线 VSIX（适用于任何 VS Code）"

    从发行页下载 `oxo-flow-vscode-v<version>.vsix`（带 `.sha256` 校验和）并直接安装：

    ```bash
    code --install-extension oxo-flow-vscode-v0.39.0.vsix
    ```

## 语言支持 {#language-support}

`.oxoflow` 文件使用专门语言（`oxoflow`），而非 TOML 别名：

- **语法高亮**——完整 TOML 语法加 oxo-flow 特性：`[[rules]]` 头、`{sample}` 风格通配符，以及 shell 命令中的 `{input[0]}` / `{output}` 模板占位符；标记无效字符串转义。
- **折叠**——每个 `[table]` / `[[rules]]` 节独立折叠。
- **代码片段**——输入 `pipeline`、`rule`、`wildcard-rule`、`conda-rule`、`when-rule`、`config`、`cluster-slurm`……（见片段建议）。

## 智能补全与悬停文档 {#smart-completion-and-hover-docs}

补全数据在构建时**从规范 `oxoflow-v1` JSON Schema** 生成（`docs/schema/oxoflow-v1.schema.json`，与 `oxo-flow schema` 导出同一产物），因此编辑器绝不会与引擎漂移。覆盖：

- 顶层表及属性（`[workflow]`、`[ai]`、`[wildcard_constraints]`、`[cluster]`……）——表数组（`[[rules]]`、`[[sample_groups]]`、`[[include]]`、`[[pairs]]`……）插入 `[[key]]` 头，标量数组插入 `key = [ … ]`
- 每个 `[[rules]]` 属性及各自悬停文档
- Schema 约束的枚举值（规则 `checksum`、集群 `backend`、配置 `type`……）
- `depends_on` / `extends` 补全**当前文件定义的规则名**
- `env_group` 补全当前文件 `[env_groups.*]` 组
- `environment = { … }` 内环境后端键（`conda`、`docker`、`singularity`、`modules`、`conda_prefix`……）

生成数据（`editors/vscode/src/generated/oxoflow-completions.json` 与 `editors/vscode/src/generated/graph-formats.ts`）已提交到仓库。修改 `docs/schema/oxoflow-v1.schema.json` 后，运行 `cd editors/vscode && npm run generate`（CI 通过 `npm run generate:check` 检查是否漂移）。

## 诊断 {#diagnostics}

`oxo-flow` CLI 可用时，扩展在后台运行 `validate --json`（及可选 `lint --json`），并将发现呈现在“问题”面板：

- CLI 报告规则时，发现**锚定到失败规则的 `name = "..."` 行**
- validate 错误、lint 警告/最佳实践提示和缺失输入警告跨两命令去重（每个路径只保留一条缺失输入发现，采用 lint 副本的规则和措辞）
- 若 CLI 无法启动，“问题”面板显示 `CLI_MISSING` 诊断并提供 **设置 CLI 可执行文件路径** 快速修复（每个文档一条，而不是每个命令一条）；CLI 输出无法解析时显示为 `CLI_OUTPUT`
- 默认保存时触发（`oxo-flow.diagnosticMode: save`）；切换 `type` 使用防抖实时诊断，`off` 禁用

**未保存缓冲区按当前显示内容诊断。** CLI 从路径读取工作流，因此脏缓冲区先暂存为文档旁临时隐藏 `.oxoflow` 文件，再对其运行 `validate`/`lint`——相对 `[[include]]` 和样本模式解析不变，快照始终删除。因此诊断描述编辑器内容，而非过期已保存文件；缓冲区脏时 Validate/Lint 命令使用相同快照路径。快照无法创建时（只读目录、磁盘错误），扩展拒绝并给出 `UNSAVED` 警告提示保存——**不会**悄悄报告已保存文件发现。

## AI 流水线生成 {#ai-pipeline-generation}

`oxo-flow: Generate Pipeline with AI…` 从 `oxo-flow.ai.backend` 选择后端（`auto` 优先配置的 CLI 提供商，否则编辑器语言模型）。CLI 后端将 `oxo-flow template "<description>" --ai -o <file>` 作为任务运行，由引擎自身生成循环负责验证。

编辑器模型后端采用**应用前验证**：模型草稿暂存为同级临时 `.oxoflow` 快照，并通过 `oxo-flow validate` 接地（与诊断相同 CLI 路径）。失败时，CLI 结构化发现——从 `--json` 报告解析的代码、消息、规则和提示——返回模型，恰好进行一轮修复，再次验证修复草稿。只有通过的流水线才写入目标——无效生成（包括修复失败）以错误呈现，发现和被拒草稿显示在 *oxo-flow* 输出通道（草稿绝不会包含在 issue 报告中），目标文件保持不动。

基础设施失败按基础设施报告，而非验证失败：`oxo-flow` 无法启动（检查 `oxo-flow.executablePath`）、检查超时或草稿无法暂存（只读目录）时，生成指明原因、不写文件，也不把唯一修复轮次浪费在模型无法修复的条件上。

## 格式化 {#formatting}

`oxo-flow: Format Document`（及标准 *Format Document* 操作）在当前缓冲区运行引擎规范化 TOML 格式化器（`oxo-flow format`）——包括未保存修改。

如需保存时自动格式化，启用 `oxo-flow.formatOnSave`（默认关闭）。这是独立选择：即使其他语言全局 *Editor: Format On Save* 关闭，也会在保存时格式化 `.oxoflow` 文档；该开关已开启时则不干预（VS Code 经标准路径调用同一格式化器）。

## 运行 CodeLens {#run-codelens}

打开 `.oxoflow` 文件时，每个 `[[rules]]` 头显示两个 CodeLens 按钮：

- **▶ 运行此规则**——运行 `oxo-flow run -t <name>`，CLI 解析为该规则及上游闭包。
- **▶ 运行至此**——对文件顺序中此规则及之前每条规则重复 `-t`，使流水线运行至此规则（含）。

两者均遵循 `oxo-flow.runArgs` 并复用缓存运行任务。偏好键盘的用户可手动传相同目标：任务定义中 `运行流水线` 接受 `target`，或在 `extraArgs` 中重复 `-t` 列出多个规则。

## 入门导览 {#onboarding-walkthrough}

首次启动显示 **oxo-flow 入门** 导览（`帮助 → 欢迎` → *导览*，或命令面板“导览…”）：四个清单步骤随操作点亮——

1. **欢迎使用 oxo-flow**——`.oxoflow` 流水线是什么、编辑器增添什么。
2. **将扩展连接到 CLI**——安装二进制或设置 `oxo-flow.executablePath`；设置变化或打开设置时完成。
3. **打开或创建流水线**——打开 `.oxoflow`、用 `oxo-flow init` 脚手架或用 AI 生成。
4. **先验证，再运行**——静态门禁优先习惯；首次验证或运行时完成。

## CLI 生命周期命令 {#cli-lifecycle-commands}

命令面板中所有命令以 `oxo-flow:` 为前缀；状态栏项显示检测到的 CLI 版本，并打开全部命令快速选择（与 `oxo-flow: Show Commands…` 相同）。`.oxoflow` 编辑器还在标题栏显示 **运行** 和 **验证** 按钮。

| 命令 | CLI 等价 |
| --- | --- |
| 运行流水线 (<kbd>Cmd/Ctrl+Alt+R</kbd>) | `oxo-flow run <file>` + `oxo-flow.runArgs` |
| 运行规则目标… (CodeLens) | `oxo-flow run <file> -t <name>…`（每个 `[[rules]]` 上方 ▶ 运行此规则 / ▶ 运行至此） |
| 试运行（仅生成计划） | `oxo-flow dry-run <file>` |
| 验证流水线 (<kbd>Cmd/Ctrl+Alt+V</kbd>) | `oxo-flow validate <file> --json` |
| 检查流水线 (<kbd>Cmd/Ctrl+Alt+L</kbd>) | `oxo-flow lint <file> --json` |
| 设置文档格式 | `oxo-flow format <file>` |
| 显示 DAG 图 (<kbd>Cmd/Ctrl+Alt+G</kbd>) | `oxo-flow graph <file> [-f <format>]`——快速选择 `ascii`、`mermaid`、`dot`、`dot-clustered`、`tree`、`metro`（记住上次选择） |
| 从检查点恢复 | `oxo-flow resume <checkpoint>`（快速选择 `**/.oxo-flow/checkpoint.json`） |
| 应用已审阅修复… | `oxo-flow run <workflow> --apply-patch <patch> --workdir <workdir>`——先选失败运行检查点，再选已审阅补丁（见下文） |
| 显示运行状态 | `oxo-flow status <checkpoint> --timing`（快速选择检查点文件，最新在前） |
| 清理输出… | `oxo-flow clean <file> -n` 预览 → 确认 → `--force`（可选 `--orphans`） |
| 使用 AI 生成流水线… | CLI 后端：将 `oxo-flow template "<description>" --ai -o <file>` 作为任务；编辑器模型后端：写入前经 `oxo-flow validate` 门禁（见 [AI 流水线生成](#ai-pipeline-generation)） |
| 显示 AI 提供方状态 | `oxo-flow ai` |
| 导出 JSON Schema（供 Even Better TOML 使用） | `oxo-flow schema > oxo-flow-schema.json` |
| 打开文档 | 在系统浏览器打开指南 |
| 打开设置 | 跳转 VS Code 设置 `oxo-flow.executablePath` |
| 报告问题 / 提出改进建议 | 打开预填 GitHub issue，附清理后诊断（版本、平台、远程、设置、输出尾部——主目录路径脱敏；绝不附流水线内容：构建报告前会从附加尾部丢弃流水线/TOML 行和被拒草稿） |
| 显示命令… | 打开与状态栏项相同的命令快速选择 |

核心流水线命令（运行流水线、运行规则目标…、试运行、验证、检查、设置文档格式、显示 DAG 图）仅在 `.oxoflow` 编辑器活动时出现在命令面板，使其他文件保持安静；其余命令（恢复、使用 AI 生成、清理、状态、AI 状态、导出 Schema、打开文档/设置、报告问题、显示命令…）始终可用。（`oxo-flow: Jump to Rule` 是 CodeLens/URI 链接使用的内部入口，在命令面板中隐藏。）长操作（验证、检查、清理预览、状态、AI 状态）显示进度通知。错误提示中的 **报告问题** 按钮会在打开时预附错误。

运行 / 试运行 / 图作为**任务**执行（`type: "oxo-flow"`），因此有专用终端面板、重跑支持和 `tasks.json` 自定义：

```json
{
  "type": "oxo-flow",
  "workflow": "pipeline.oxoflow",
  "kind": "run",
  "jobs": 8,
  "keepGoing": true,
  "target": "results/all",
  "extraArgs": ["--profile", "slurm"]
}
```

`kind` 选择生命周期：`run`（默认）、`dry-run`、`graph`、`resume`、`generate` 或 `apply-repair`。`resume` 的 `workflow` 保存检查点路径（如 `.oxo-flow/checkpoint.json`）；`generate` 任务以 `extraArgs[0]` 为描述运行 `oxo-flow template "<description>" --ai -o <file>`；`apply-repair` 以 `patch` 和 `workdir` 定义字段运行 `oxo-flow run <workflow> --apply-patch <patch> --workdir <workdir>`；`graph` 用 `format` 选择 `-f` 输出格式（`ascii`、`dot`、`dot-clustered`、`tree`、`mermaid`、`metro`；CLI 默认 ASCII）。在多根工作区中，相对 `workflow` 解析到任务所属的工作区文件夹（`tasks.json` 作用域），而非总是第一个文件夹。`oxo-flow.autoOpenGraph` 仅在成功的 `run` 任务后打开图——绝不会在 `dry-run`、`graph`、`resume`、`generate`、`apply-repair` 或内部 `clean` 任务后打开。

### 应用已审阅修复（修复连续性） {#apply-reviewed-repair-remediation-continuity}

**应用已审阅修复…** 闭合自愈循环第三个界面：人类审阅（或另一界面产生）的修复补丁在各处经**相同** CLI 已验证修复路径应用，因此实际运行的是审阅补丁，每个界面均有相同 `REPAIR_APPLIED` / `REPAIR_RERUN_*` 叙述和检查点 `repair_record`。命令：

1. 快速选择失败运行检查点（`**/.oxo-flow/checkpoint.json`）。
2. 解析工作流：优先工作目录暂存 `workflow.oxoflow`（Web 创建运行），否则流水线选择器。
3. 请求已审阅补丁文档——完整 `.oxoflow` 工作流，形状与 CLI `apply_fix` 写入完全相同（无 diff 语法）。
4. 将 `oxo-flow run <workflow> --apply-patch <patch> --workdir <workdir>` 作为任务执行。

扩展调用 CLI 二进制，因此扩展应用路径构造上**就是** CLI 路径；跨界面对等测试体系（仓库 `tests/remediation_continuity.rs`）证明应用工作流与 `REPAIR_*` 检查点结果在 CLI、Web 路由（`POST /api/runs/{id}/apply-repair`）和扩展 argv 间收敛。补丁仅在重试期间规则失败时应用，CLI 在任何写入前对照其替换的工作流验证——会丢弃规则或节的补丁被拒绝，绝不盲写。

## 设置 {#settings}

| 设置 | 默认值 | 说明 |
| --- | --- | --- |
| `oxo-flow.executablePath` | `oxo-flow` | CLI 二进制路径（可按机器覆盖，如 SSH 远程） |
| `oxo-flow.diagnosticMode` | `save` | `off`、`save` 或 `type` |
| `oxo-flow.enableLintDiagnostics` | `true` | 将 `lint` 发现合并进问题面板 |
| `oxo-flow.runArgs` | `[]` | Run Pipeline 附加参数 |
| `oxo-flow.formatOnSave` | `false` | 每次保存用 `oxo-flow format` 格式化文档 |
| `oxo-flow.autoOpenGraph` | `false` | 仅在成功的 `run` 任务后打开 DAG 图（上次格式，默认 ASCII） |
| `oxo-flow.ai.backend` | `auto` | **Generate Pipeline with AI** 后端：`auto` 配置 CLI 提供商时用它，否则编辑器语言模型；`cli` / `ide` 强制单路径（`ide` 路径验证每份草稿、重新验证一轮修复，之后才写文件） |
| `oxo-flow.trace` | `false` | 将每次 CLI 调用记录到 *oxo-flow* 输出通道——每个启动的 CLI 命令记为 `[cli] …`，每次任务启动记为 `[task] …` |

## 远程与不可信工作区 {#remote-and-untrusted-workspaces}

扩展声明 `extensionKind: workspace`，因此在 SSH / dev-container 会话中**在远程**运行，即流水线和 CLI 所在处。由于调用本地二进制，扩展拒绝在不可信工作区激活。

## 另请参见 {#see-also}

- [编辑器设置](../how-to/editor-setup.md)——其他编辑器（Zed、Helix、Neovim、JetBrains……）及 Even Better TOML Schema 关联
- [工作流格式](workflow-format.md)——完整 `.oxoflow` 参考
