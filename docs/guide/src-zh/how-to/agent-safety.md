# Agent 安全与工作区纪律 {#agent-safety-workspace-discipline}





!!! info "中文翻译说明"
    本页由 coding agent 直接依据英文原文逐页翻译；命令、代码、路径和诊断标识符保持不变。如语义存在疑问，请以英文原文为准；欢迎提交术语或译文修正。

    [阅读英文原文](https://traitome.github.io/oxo-flow/latest/how-to/agent-safety/)

AI agent 越来越多地直接操作 oxo-flow：探查输入、编写工作流、运行并修复失败。这使得 agent 成为他人数据的操作者。本页是操作契约 —— 相同规则随 [AI Agent Skill](../SKILL.md) 提供，因此规范 agent 会自动加载。

**引擎自身的门禁保护规则 shell，而不是你的终端。** lint 会提前标记危险 shell 模式（`E011`），运行时 shell 命令守卫会阻止在运行工作目录之外递归删除，并返回 `Validation` 错误；`[engine] protected_data_trees` 会在下次运行前检测已声明数据树的漂移。这些门禁都无法阻止 agent 自己的 `rm`、`mv` 或截断重定向 —— 它们只适用于引擎执行的规则 shell。以下规则可以。

## 七条规则 {#the-seven-rules}

1. **输入只读。** 未经人类明确授权，绝不删除、移动或覆盖输入（参见[授权](#authorization-required)）。
2. **变更前先快照。** 使用 `cp -a` 将目标复制到临时目录，并先记录校验和。写入新文件，成功后再重命名。
3. **绝不原地截断。** 使用 `>>` 追加；向本次任务未创建的既有路径使用 `>` 重定向属于破坏性写入。
4. **探查限制在项目内的一个临时目录。** 不写 `$HOME`，不向全局 `/tmp` 散落文件，不在工作目录之外写入。
5. **记录每次变更操作**到 `.oxo-flow/agent/operations.log`。
6. **保护输入树**，在每个使用供应商数据的工作流中设置 `[engine] protected_data_trees`。
7. **只读检查。** 优先使用 `oxo-flow status`、`oxo-flow report`、`oxo-flow provenance verify` 和 `dry-run`，而不是临时 shell 命令。

## 工作区布局 {#workspace-layout}

将 agent 创建的所有内容保留在项目内。每个任务一个临时目录，外加仅追加日志：

```
<project>/
├── raw/                    # inputs — READ-ONLY
├── reference/              # inputs — READ-ONLY
├── <project>.oxoflow
└── .oxo-flow/
    ├── checkpoint.json     # engine state
    ├── agent/
    │   ├── operations.log  # append-only JSONL journal
    │   └── 2026-11-08-align/   # one scratch tree per task
    │       ├── tmp/        # TMPDIR for probes and tools
    │       ├── snapshots/  # cp -a copies of anything you mutate
    │       └── probes/     # throwaway experiments
    └── ai_sessions/        # AI session archives (engine-managed)
```

将 `.oxo-flow/agent/` 添加到项目 `.gitignore`（`.oxo-flow/` 通常已被忽略）。只删除自己创建的临时目录，并且只在任务完成后删除。

## 快照、变更、验证 {#snapshot-mutate-verify}

在修改任何不属于自己临时输出的内容之前：

```bash
SCRATCH=".oxo-flow/agent/$(date +%F)-<task>"
mkdir -p "$SCRATCH"/{tmp,snapshots,probes}

# 1. Snapshot + record the pre-state checksum
cp -a reference/panel.bed "$SCRATCH/snapshots/panel.bed.pre"
sha256sum reference/panel.bed >> "$SCRATCH/snapshots/checksums.pre"

# 2. Work on a COPY, never in place
cp -a reference/panel.bed "$SCRATCH/panel.bed.new"
sed -i 's/hg19/hg38/g' "$SCRATCH/panel.bed.new"

# 3. Rename only after the human-approved review, then verify
cmp -s "$SCRATCH/panel.bed.new" reference/panel.bed || true   # expected: differs
sha256sum "$SCRATCH/panel.bed.new"
```

相同纪律适用于命令：对输入执行 `mv`、`dd of=<input>`、`truncate -s 0 <input>`、`find <input-tree> -delete` 和 `sed -i <input>` 都属于需要授权的破坏性写入。

## 探查隔离 {#probe-isolation}

将所有写入临时数据的工具指向任务临时目录。引擎也会向规则 shell 和钩子导出这些变量 —— 对于自行运行的探查，请在 shell 中导出：

```bash
export OXO_FLOW_TMPDIR="$PWD/$SCRATCH/tmp"   # per-invocation override
export TMPDIR="$OXO_FLOW_TMPDIR" TMP="$OXO_FLOW_TMPDIR" TEMP="$OXO_FLOW_TMPDIR"
```

对于工作流，优先使用配置键，使未来每次运行都继承：

```toml
[engine]
tmp_dir = ".oxo-flow/agent/tmp"
```

## 操作日志 {#the-operation-journal}

每条**变更性**命令追加一行 JSON —— 这是使 agent 会话可事后审阅的审计轨迹：

```bash
journal() {
  local exit_code=$?
  printf '{"ts":"%s","cwd":"%s","cmd":"%s","exit":%d,"note":"%s"}\n' \
    "$(date -u +%FT%TZ)" "$PWD" "$1" "$exit_code" "${2:-}" \
    >> .oxo-flow/agent/operations.log
}

journal_do() { local note=$2; "$@"; local rc=$?; journal "$*" "$note"; return $rc; }
```

只读检查（`ls`、`cat`、`grep`、`oxo-flow status`）无需记录。缺少变更操作的日志比没有日志更糟 —— 先记录，再运行。

## 保护输入树 {#protect-input-trees}

逐工作流选择启用；引擎记录基线，并在数据树漂移时拒绝运行：

```toml
[engine]
protected_data_trees = ["raw/", "reference/"]
```

详情见[工作流格式 —— `[engine]`](../reference/workflow-format.md#engine-runtime-disk-pressure-guard)。这是**检测而非预防** —— 它在下次 plan/dry-run/run 时捕获带外变更，并不会在删除发生时阻止。将其作为规则 1–3 之后的兜底，绝不能当作触碰输入的许可。

## 需要授权 {#authorization-required}

以下操作越过了界限。先询问人类 —— 引用确切命令、说明目标、给出原因，并等待明确的“是”：

| 操作 | 示例 |
|---|---|
| 删除数据 | `rm`、`rmtree`、`find -delete`、清空目录 |
| 移动/重命名输入 | `mv raw/ raw_old/`、重命名参考文件 |
| 截断或重写 | `> input.fq`、`truncate`、`dd of=`、`sed -i` |
| Git 历史/数据变更 | `git checkout --`、`git clean -fdx`、`git reset --hard` |
| 放松引擎门禁 | `--allow-protected-drift`、对共享输出使用 `--rerun` |
| 项目外写入 | 工作目录之外的任何路径 |

如果无法联系人类：停止，写下预期操作及其必要性，留待审阅。绝不猜测。

## 清理 {#cleanup}

- 只移除本次任务创建的临时目录，且须在交付阶段签署通过后。
- 绝不“清理”输入、非自己创建的输出或 `.oxo-flow/` 引擎状态（`checkpoint.json`、`ai_sessions/`）。
- 优先使用 `oxo-flow clean --dry-run`，而不是手动删除运行输出。
