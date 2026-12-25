# wait {#wait}

!!! info "中文翻译说明"
    本页由 coding agent 直接依据英文原文逐页翻译；命令、代码、路径和诊断标识符保持不变。如语义存在疑问，请以英文原文为准；欢迎提交术语或译文修正。

    [阅读英文原文](https://oxo-flow-docs.invalid/latest/commands/wait/)

等待工作目录中的运行结束，然后报告其结果。它是轮询输出文件的 shell 监督程序的原生替代品，与[`run --background`](run.md#background-runs-background)（或其别名 `run --detach`）配合使用。

## 用法 {#usage}

```bash
oxo-flow wait [--workdir DIR] [--checkpoint PATH] [--timeout SECS] [--interval SECS]
```

## 选项 {#options}

| 选项 | 默认值 | 说明 |
|---|---|---|
| `--workdir` | 当前目录 | 要监视的运行目录。运行持有 `.oxo-flow/lock`；后台 PID 文件为 `.oxo-flow/background.pid`；运行结果为 `<checkpoint>.status`（位于检查点旁） |
| `--checkpoint` | `<workdir>/.oxo-flow/checkpoint.json` | 用于检查最终判定的检查点。与 [`run --checkpoint`](run.md#variant-checkpoints-checkpoint) 配合使用。省略 `--workdir` 时，检查点记录的运行目录提供锁/PID/状态位置；检查点存在前，`wait` 只轮询它（绝不轮询调用方 cwd），即使从未写入检查点，也会立即报告已记录的 `failed` 状态；进程已消失的 `running` 状态会报告为 `failed` 且 `run_state: "running"`（退出码 `1`）。需要立即等待时传入 `--workdir` |
| `--timeout` | `0` | 放弃前最多等待秒数（`0` = 无超时） |
| `--interval` | `5` | 检查检查点之间的轮询间隔（秒） |

## 退出状态 {#exit-status}

| 代码 | 含义 |
|---|---|
| `0` | 运行记录为 `succeeded`（权威判定——上次运行遗留的 `failed_rules` 条目报告为 `stale_failed`，绝不视为失败）。被 false `when` 门禁跳过的规则计为跳过 |
| `1` | 运行记录为 `failed`（会打印错误消息——包括预检拒绝），在记录终止状态前被终止，或（无状态文件的旧运行）检查点中存在规则失败/仍在途 |
| `3` | 超时时间已到而运行仍活跃——运行会继续 |
| `4` | 没有活跃运行且未找到检查点——包括 `--checkpoint` 路径在超时内从未出现，以及空（零字节）检查点文件 |

运行自身的终止结果来自 `<checkpoint>.status`，由运行进程写入检查点旁（在工作目录锁之后、任何可能失败的预检之前立即启用）。每检查点位置可防止烟测/测试/完整变体共享工作目录时混淆彼此结果；也覆盖首次保存检查点前发生的预检失败，`wait --checkpoint` 仅凭状态文件即可报告。因此，在先前干净检查点之后发生预检失败会被视为**失败**，而不是虚假成功。失败/在途规则名称打印到 stderr。使用全局 `--json` 参数时，相同判定在 stdout 输出为单个文档：

```json
{
  "command": "wait",
  "status": "failed",
  "run_state": "failed",
  "checkpoint": "/data/run/.oxo-flow/checkpoint.json",
  "elapsed_seconds": 12,
  "timeout_seconds": null,
  "message": "protected data tree drift detected (1 file(s) changed since baseline)",
  "failed": [],
  "running": [],
  "skipped_when_false": [],
  "stale_failed": []
}
```

每种结果都以相同顺序输出同样的十一个字段；不适用的字段为 `null`（`run_state`、`timeout_seconds`、`message`）或空数组（四个规则列表）。`status` 选择结果：

| `status` | 退出码 | `run_state` | 含义 |
|---|---|---|---|
| `succeeded` | `0` | `succeeded`（运行状态文件）或 `null`（旧检查点） | 运行记录为 `succeeded`，或没有状态文件的旧检查点中没有失败或在途规则。成功文档的 `failed`/`running` 为空；`skipped_when_false` 列出被 false `when` 门禁跳过的规则，`stale_failed` 列出检查点保留的上次运行失败记录（仅供参考） |
| `failed` | `1` | `failed`（运行状态文件）、`running`（进程消失后状态仍为 `running`，包括首个检查点写入之前）、`unknown`（观察到活动但从未写入状态文件）或 `null`（旧检查点存在失败或在途规则） | `failed` 运行状态或旧检查点（`run_state: null`）在 `failed`/`running`/`skipped_when_false` 中携带检查点判定；`running` 或 `unknown` 运行状态报告空的规则列表（运行未记录规则判定——检查点可能缺失或陈旧）。仅当运行状态为 `failed` 时，`message` 携带记录下来的运行失败文本 |
| `timeout` | `3` | `running` | `--timeout` 到期时运行仍活跃；`timeout_seconds` 是触发的超时值，规则列表为空 |
| `no-run` | `4` | `null` | 没有活跃运行且没有包含状态的检查点（检查点缺失、空（零字节）检查点，或 `--checkpoint` 路径在超时内从未出现） |

`stale_failed` 仅出现在 `succeeded` 文档中；`timeout_seconds` 仅出现在 `timeout` 文档中；`message` 仅出现在由 `failed` 运行状态报告的 `failed` 文档中。不可读或格式错误的检查点会以共享失败信封（`errors[]`，`code: "CHECKPOINT"`）和退出码 `1` 报告，而不是判定文档；唯一例外是 `--workdir` 等待且运行已记录状态文件判定（`succeeded` 或 `failed` 状态，或进程已消失的 `running` 状态）——此时报告该判定，不可读的检查点贡献空的规则列表。

## 如何检测完成 {#how-completion-is-detected}

- 当 `.oxo-flow/background.pid` 指向存活进程时，**后台**子进程仍然存活；子进程退出时会删除该文件（包括信号终止路径）。PID `0` 和越界 PID 会被忽略。
- **任何**运行（前台或后台）在整个生命周期内持有工作目录锁 `.oxo-flow/lock`，因此 `wait` 也能检测从另一终端启动的前台运行。
- 两种信号都不再活跃后，`<checkpoint>.status` 提供该检查点的终止结果。它按检查点区分：共享工作目录的另一变体的活动绝不会使已完成变体的状态失效。进程消失后状态仍为 `running`，意味着运行被终止或崩溃（退出 1）：无论检查点是否曾写入，文档都保持 `run_state: "running"`，报告空的规则列表与 `message: null`；状态仍为 `running` 且进程存活时，会获得一个轮询间隔来记录终止结果。`succeeded` 状态是权威判定；陈旧检查点 `failed_rules` 条目报告为 `stale_failed`，而不是失败。
- 空（零字节）检查点不是一次运行：`wait` 报告 no-run（4），而不是成功。
- 检查点读取先 stat 且大小受限（`OXO_FLOW_CHECKPOINT_MAX_BYTES`，默认 64 MiB）：检查点路径上的非普通文件（FIFO/套接字/设备）会在打开前被拒绝，因此预植 FIFO 无法挂住轮询循环；超限文件会像其他不可读检查点一样显示为 `CHECKPOINT` 错误。
- 对于没有状态文件的旧运行，检查点提供规则级对账：如果 `running` 集合、持久化中断标记或非终止执行记录非空，意味着运行在完成这些规则前死亡；`when` 判定为 `false` 的 `failed_rules` 条目是跳过，而非失败。

由于 PID 文件由启动器在退出前写入，以下序列无竞争：

```bash
oxo-flow run pipeline.oxoflow --detach
oxo-flow wait --workdir "$(pwd)" --timeout 3600 || echo "run failed or timed out"
```

## 示例 {#examples}

```bash
# Wait for a detached run, then run validation only on success
oxo-flow run pipeline.oxoflow --background
if oxo-flow wait --workdir . --timeout 7200; then
  oxo-flow run validate.oxoflow
fi

# Machine-readable supervision
oxo-flow wait --workdir . --json | jq -r '.status, (.failed[]?)'

# Watch a variant run that uses its own checkpoint (works from any cwd)
oxo-flow run pipeline.smoke.oxoflow \
  --checkpoint .oxo-flow/smoke.checkpoint.json --background
oxo-flow wait --checkpoint /data/run/.oxo-flow/smoke.checkpoint.json --timeout 600
```

## 注意 {#notes}

- `wait` 只读：绝不写检查点或运行状态，也绝不向运行发送信号。要停止运行，使用 `kill <pid>`（PID 位于后台摘要和 PID 文件中）。
- 轮询节奏有意保持粗粒度（5 秒）。完成的运行会在下次轮询检测到；实时每规则进度请使用 [`oxo-flow status`](status.md) 或运行日志。
- 如果只给出 `--checkpoint`，且运行尚未写入首个检查点，`wait` 会轮询该检查点（受 `--timeout` 限制）以了解运行目录；它绝不探测调用方 cwd，因此那里的无关运行不能代替此运行回答。需要立即等待时传入 `--workdir`（后台启动器会打印可复制的确切参数组合）。
