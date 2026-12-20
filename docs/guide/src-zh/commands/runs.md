# `oxo-flow runs` {#oxo-flow-runs}







!!! info "中文翻译说明"
    本页由 coding agent 直接依据英文原文逐页翻译；命令、代码、路径和诊断标识符保持不变。如语义存在疑问，请以英文原文为准；欢迎提交术语或译文修正。

    [阅读英文原文](https://traitome.github.io/oxo-flow/latest/commands/runs/)

管理 web create-run 物化生成的每次运行工作区树。

---

## 用法 {#usage}

```
oxo-flow runs <SUBCOMMAND>
```

---

## 子命令 {#subcommands}

### `runs gc` {#runs-gc}

回收已结束的 Web 运行遗留的**陈旧的每次运行工作区树**。

每次 Web 运行（通过 `POST /api/runs` 创建）都会在 Web 工作区下获得自己的不可变树：

```
<OXO_FLOW_WORKSPACE>/users/<user_id>/runs/<run_id>/
```

该树包含工作流快照（`workflow.oxoflow`）、暂存的输入/包含项、检查点、日志和输出。运行结束时没有任何机制回收该树，因此长期运行的服务器会永远为每次运行累积一个目录。`runs gc` 会清扫这些陈旧树。

```bash
oxo-flow runs gc [--older-than DAYS] [--user NAME] [--dry-run] [--json]
```

| 选项 | 默认值 | 描述 |
|---|---|---|
| `--older-than` | `90` | 仅回收其运行至少在这么多天前结束的树 |
| `--user` | （所有用户） | 按用户名将清扫限制为单个用户 |
| `--dry-run` | 关闭 | 报告将回收的内容而不删除任何内容 |
| `--json` | 关闭 | 将完整报告作为 JSON 文档输出到 stdout |

**安全防护。** 仅当以下所有条件均成立时才会删除树；每项防护都经过独立测试：

- **仅限终态运行** — 运行必须为 `completed`、`failed` 或 `cancelled`。活跃运行（`queued`、`running`、`paused`）绝不会被触碰。
- **非谱系目标** — 重试和恢复会创建一个*新*运行行，复制前驱的 `workdir`。由两个或更多行共享的 `workdir` 仍标识后续运行所依赖的树，因此任何此类树都会被保留。
- **时间门槛** — 运行必须至少在 `--older-than` 天前结束（若没有结束时间，则按创建时间计算）。无法解析的时间戳会被视为过新，并保留该树。
- **受保护输出** — 如果树带有已声明的受保护输出（或其工作流快照无法解析，此时按失败关闭原则视为受保护），则保留该树。
- **运行根目录限制** — 删除操作只会针对父目录名称字面为 `runs` 的路径，并且会先对运行 ID 和用户 ID 进行路径遍历校验。其他任何内容都会被跳过。

`runs gc` 不会获取引擎的工作目录锁：终态已经意味着子进程已退出（释放其 flock），因此上述时间门槛就是并发防护——在同时会启动运行的服务器上，请将 `--older-than` 保持为默认值（或更大）。

**`runs gc` 会删除什么：**

- 仅删除通过上述每项防护的完整 `<...>/runs/<run_id>/` 树
- 单个树删除失败会增加失败计数，并且在 `--dry-run` 之外，会在报告其余结果后使命令以非零状态退出

```bash
# Preview
oxo-flow runs gc --dry-run

Run trees: 12 run(s) scanned
  · /srv/oxo-flow/workspace/users/9f1e.../runs/f0c2... would be deleted

Summary: 1 run tree(s) would be deleted, 42.3 MiB freed
  11 run tree(s) kept

# Sweep, restricted to one user
oxo-flow runs gc --user alice --older-than 30
```

**说明：**

- 时间门槛从运行的 `finished_at` 起算（回退到 `created_at`），因此即使树中的文件最近被触碰，很久以前结束的运行仍符合条件
- 谱系防护以跨运行行共享的 `workdir` 字符串为键——重试/恢复正是用该机制将新运行指向现有树——因此，只要较新的运行仍依赖其树，即使该运行本身已很旧，也仍会被保留
- `--json` 会输出 `{dry_run, older_than_days, user, scanned, reclaimed_count, skipped_count, failed_count, bytes_freed, reclaimed, skipped}`，每次运行的详细信息位于 `reclaimed` 和 `skipped` 下
- 此首个版本有意不包含 `runs gc` [engine] 配置：这些设置是 CLI 标志而非工作流键，因此该命令无需先打开工作流文件即可针对任何工作区运行

---

## 选项 {#options}

| 选项 | 短选项 | 描述 |
|---|---|---|
| `--verbose` | `-v` | 启用调试级别日志记录 |

---

## 示例 {#examples}

```bash
# Preview everything eligible under the default 90-day gate
oxo-flow runs gc --dry-run

# Reclaim one user's stale trees older than 30 days
oxo-flow runs gc --user alice --older-than 30

# Machine-readable report
oxo-flow runs gc --json
```

---

## 说明 {#notes}

- 该命令读取 `DATABASE_URL`（默认 `sqlite://oxo-flow.db`）来枚举运行，并读取 `OXO_FLOW_WORKSPACE`（默认 `workspace`）来定位树——这些与 Web 服务器使用的来源相同，因此请将两者都指向服务器的值
- 目前尚无任何机制自动回收运行树：`runs gc` 是唯一的清扫器，且这是一项手动、可审计的操作
