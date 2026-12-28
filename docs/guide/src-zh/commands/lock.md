# `oxo-flow lock` {#oxo-flow-lock}

!!! info "中文翻译说明"
    本页由 coding agent 直接依据英文原文逐页翻译；命令、代码、路径和诊断标识符保持不变。如语义存在疑问，请以英文原文为准；欢迎提交术语或译文修正。

    [阅读英文原文](https://oxo-flow-docs.invalid/latest/commands/lock/)

生成或验证工作流级锁文件，用于固定一次运行
允许消费的内容。

```bash
# Write (or refresh) oxo-flow.lock beside the workflow
oxo-flow lock my_pipeline.oxoflow

# CI gate: verify without mutating anything
oxo-flow lock --check my_pipeline.oxoflow
```

| 标志 | 说明 |
|---|---|
| `-o, --output <PATH>` | 用于写入/检查的锁文件路径。默认：工作流旁的 `oxo-flow.lock`。`run --locked` 始终读取工作流旁的 `oxo-flow.lock`——见[锁必须存在的位置](#where-the-lock-must-exist) |
| `--check` | 验证现有锁而不是写入；绝不修改文件 |
| `--profile <NAME>` | 固定 `run --profile NAME` 会看到的配置（合并语义与 `run` 相同） |
| `--arg KEY=VALUE` | 固定运行将使用的配置覆盖（语义与 `run --arg` 相同）；可重复 |
| `--json` | 在 stdout 上输出一份机器可读报告（人类可读报告保留在 stderr） |

`lock` 接受与 `run` 相同的工作流解析方式：显式路径，或
自动发现（`main.oxoflow`，否则当前目录中的第一个 `*.oxoflow`）。锁路径绝不能是工作流文件本身（用法
错误），这样拼写错误就不会用锁 JSON 覆盖工作流。

## 退出码 {#exit-codes}

| 代码 | 模式 | 含义 |
|---|---|---|
| `0` | 两者 | 已写入锁 / 锁匹配且有效 |
| `2` | `--check` | 漂移、锁缺失，或锁文档无效/不可读 |
| `4` | 两者 | 工作流本身无法解析、加载或展开（用法/解析错误） |
| `1` | 写入 | 任何其他失败（例如无法写入锁文件） |

工作流发现失败和显式错误路径的行为完全相同
（`4`），在两种模式下都是如此。

加载失败会打印完整的错误原因链——与 `run`、`validate` 打印的诊断相同，例如
`cannot load workflow bad.oxoflow: failed to load bad.oxoflow: config error: [resource_budget] max_cost amount = 0 must be a finite value greater than 0`
——同时出现在人类可读消息和 `--json` 的 `error` 字段中；文件缺失时报告 `workflow file not found`，而不是解析失败。

## 锁固定了什么 {#what-the-lock-pins}

该文档是规范化的按键排序 JSON，格式标签为
`oxo-flow.lock/v1`：

- 工作流文件的内容 `sha256`、其感知覆盖的
  `workflow_resolved_hash`（与运行记录在其检查点中的标识相同），以及规范化元数据契约摘要；
- 解析后的 `[config]` 快照（排除引擎注入的键）。存储
  形式：声明为 `sensitive = true` 的键始终是 SHA-256 摘要；一个
  未声明为敏感、但名称看起来像凭据的键
  （包含 `KEY`/`TOKEN`/`SECRET`/`PASSWORD`/`PASSWD`/`CREDENTIAL(S)` 片段——
  包括驼峰拆分——或裸 `apikey`/`pwd` 拼写，例如
  `API_TOKEN`、`apiKey`、`apikey`、`db_password`）**也**存储为
  SHA-256 摘要；**其他所有配置值，包括未声明的
  `--arg KEY=VALUE`，都原样存储**。`lock` 在提交前
  警告：未声明的覆盖以明文固定。切勿通过普通配置键固定机密——将其声明为
  `sensitive = true`（或使用形似凭据的名称）；
- include 图——本地 include 的工作流根相对路径加内容摘要，固定 git 模块的
  `repo@ref` 加解析后的 HEAD SHA 和内容摘要；
- 来自引擎环境锁解析的逐规则环境标识：解析后的容器摘要、按键排序的环境锁哈希，
  或显式哨兵值（见下文），加上工作流写明的已声明软件
  （镜像标签、裸环境名、环境文件路径和内容摘要、模块列表）。该标识归属于
  运行 `lock` 的主机上解析器选择的后端（作者 `prefer`、操作员
  偏好以及本地后端/守护进程可用性；issue #1605），因此同一份已提交的锁
  在会回退到不同后端的主机上可能报告漂移——请在具备预期后端的主机上生成并检查它，
  并保持锁与 CI 之间的 `OXO_FLOW_ENV_PREFER` 一致；
- 每条规则可静态解析的 `script` 文件的内容摘要
  （issue #1486 A1）。仅凭声明的路径无法发现原地正文编辑，否则
  工作流会显示“未更改”，而实际执行的代码已变化。被固定的文件是声明实际运行的文件：
  裸路径，或解释器引导声明中的脚本参数
  （`python scripts/gen.py`、`bash scripts/x.sh`、
  `/usr/bin/env python scripts/x.py`，包括带路径限定和版本后缀的解释器名称，如 `/usr/bin/python3` 和
  `python3.11`）。脚本作为规则上的 `script`
  条目被固定：`{declared, content_sha256}`（静态声明但不可读的文件记录 `unresolved`）。分离取值的解释器
  标志（包括 Julia 和 Ruby 选项）会被消费，使被固定的文件是脚本参数，而普通 `R` 的 `--file=FILE`/`-f FILE` 命名
  该脚本（`Rscript` 两者都不支持；`Rscript --file FILE` 仍
  命名位置脚本）；内联代码和模块形式没有脚本条目，并且与解释器基名相同的带路径限定首 token
  （`scripts/R`、`scripts/env`）会被视为
  裸脚本路径，除非其路径看起来像解释器位置（`bin`/`shims` 组件或 `/opt` 路径）。shell 引号包裹或转义的
  字面路径会解析为一个 shell 词，并像任何静态路径一样被固定（`$`、反引号和 `{...}` 占位符即使在
  引号内也保持动态）。动态 token（`$PWD/…`、`~/…`、未加引号的
  通配符，或展开后仍带占位符的 `{config.*}`）、
  没有脚本参数的解释器引导形式（`python -m module`），以及
  `scratch = true` 规则的相对脚本（锚定到运行工作目录，而锁无法知道该目录）
  **完全不会被固定**——shell/运行会解析它们，且工作流内容哈希仍覆盖该声明；固定
  `unresolved` 会让一个运行正常的工作流永远无法通过 `--check`。
  `script` 条目在 `oxo-flow.lock/v1` 内是增量的（不提升格式标签）：在该条目存在之前写入的锁，
  对于脚本规则会以 `LOCK-008` 失败关闭，直到重新生成；而不知道此字段的旧引擎
  会将包含该字段的锁作为未知字段拒绝（`LOCK-007`）——请使用同一代引擎生成
  和验证锁；
- `lock_digest`——对规范化文档（排除摘要字段本身）计算 SHA-256，
  因此对已固定字段的编辑——或注入的未知字段
  （未知字段会作为 `LOCK-007` 被拒绝）——都可被检测到。生成引擎版本
  包含在摘要内。

路径以工作流相对路径记录，使用 `/` 分隔符。同一逻辑
工作流在不同工作目录中会生成逐字节相同的锁字节，并且使用**相同引擎
版本**重新生成未更改的工作流也是逐字节相同的——`generated_by.engine_version` 是
摘要的一部分，因此不同发行版会产生不同的锁字节（请有意重新生成，然后审查差异）。

## 什么*不*被固定 {#what-is-not-pinned}

锁是**已声明输入的证据，而不是逐位可复现性的保证**：

- 它从不拉取镜像、联系注册表或求解软件包。容器摘要是本地运行时离线时能报告的任何值；
  缺失的镜像会记录 `unresolved` 哨兵值，而不是伪造的摘要。请先拉取你打算固定的镜像，然后生成锁。
- 它不证明工具在另一台主机上的行为完全相同，也不解决超出工作流自身环境文件/锁文件所声明的传递依赖。
- `lock_digest` 证明文档的字段就是一起被哈希的那些字段。
  它不是签名，也不是外部公证；重写整个文档（包括摘要）的行为者会生成一份
  自洽但不可信的锁。将锁提交到版本控制，这样先前审查过的修订版本才能暴露重写。
- 动态输入不会被固定：运行时检查点重入实例（执行期间发现的 `checkpoint_manifest` 值）以及
  `--samples @file` 样本表的内容不在锁中（已声明的元数据在锁中）。
  生成时的样本发现会展开当时磁盘上的任何数据，因此规则映射反映的是那一刻；验证
  在子集方向上是宽松的（仅存在于锁中的规则不算发现项）。
- 受锁强制执行的 `resume` 会用当前值覆盖前驱检查点的
  `lock_digest`，而不会先比较它们；前驱输出的复用仍受检查点记录的
  新鲜度和内容哈希约束，但该摘要并不证明较早的运行已经过锁验证。
- `-o custom.lock` 文件对于 `lock --check -o` 和外部工具是有效产物，但
  **强制执行不会读取它**（见下文）。

## 强制执行锁 {#enforcing-the-lock}

有两个开关会强制执行验证；两者都不启用时，不会读取任何锁，行为保持不变：

```bash
# Explicit per-invocation enforcement
oxo-flow run --locked my_pipeline.oxoflow
```

```toml
# Persistent enforcement — inherited by web-spawned, queued, and cluster runs
[engine]
locked = true
```

`run --locked` 优先于配置键。验证发生在**任何
规则执行之前，以及运行创建输出之前**：缺失或过期的锁
会失败关闭。

由于 `[engine] locked = true` 是锁所固定的工作流字节的一部分，请先添加该键，然后生成（或重新生成）锁。

恢复会继承配置键，因此已锁定的工作流也不能在漂移后恢复。修复路径会重写工作流然后重新验证：
在**强制执行**的锁下，AI 或经审查的修复会在验证重跑时被拒绝（`LOCK-002`），无论是 `--locked` 还是 `[engine]`
形式——父运行以 `REPAIR_RERUN_FAILED` 非零退出，且不会执行任何已修补的规则。请审查修复，在不启用强制执行的情况下应用它（或应用后重新锁定），然后重新生成锁并在强制执行下运行。

### 锁必须存在的位置 {#where-the-lock-must-exist}

强制执行只读取 `<workflow dir>/oxo-flow.lock`；`run --locked`
没有锁路径覆盖，也不会读取 `-o` 自定义路径。这对于执行工作流**副本**而非源树的运行很重要：

- **Web / 排队运行**（`POST /api/runs`）会将 `workflow.oxoflow` 以及
  客户端的 `include_files` 暂存到每次运行的工作目录中。带有
  `[engine] locked = true` 的工作流还必须暂存 `oxo-flow.lock`——将其作为
  `include_files` 条目发送，键为 `oxo-flow.lock`。没有它，运行
  会以 `LOCK-001` 失败关闭（这是关闭式失败，不是绕过）。
- **远程集群运行**会传送运行工作目录；同一个 `include_files`
  条目随之传递。没有锁时，远程运行会以 `LOCK-001` 失败。
- **`publish` 捆绑包**不包含 `oxo-flow.lock`（见
  [`publish`](publish.md)）；如果捆绑的工作流强制执行，请在解压目录内重新生成锁。

`run`/`resume` 检查点记录已验证的 `lock_digest`，而
`provenance verify` / `provenance attest` 会报告它。仅当锁生效时，该摘要才会并入
`workflow_resolved_hash`，因此没有锁的运行会保留其锁前标识和字节。

## 漂移诊断 {#drift-diagnostics}

| 代码 | 含义 |
|---|---|
| `LOCK-001` | 强制执行下缺少锁 |
| `LOCK-002` | 工作流内容哈希、解析后哈希或元数据摘要已更改 |
| `LOCK-003` | 添加、移除或更改了 `[config]` 值 |
| `LOCK-004` | 规则的环境标识或声明的软件已更改，或当前规则未固定 |
| `LOCK-005` | include 已更改、添加、移除或无法解析（字段级发现会指明 `source`/`repo`/`ref`/`resolved_sha`/`content_sha256`） |
| `LOCK-006` | 环境标识无法解析——未知值永不比较为相等 |
| `LOCK-007` | 锁文档格式错误、不受支持，或其自身摘要不匹配 |
| `LOCK-008` | 规则声明的 `script` 内容已更改、未被锁固定（锁是在脚本字段存在之前写入的），或其摘要为 `unresolved`——未知值永不比较为相等 |

每条发现都会指明规则/字段以及锁定值（`expected`）和当前值（`actual`）。

### 未知值永不视为匹配 {#unknown-is-never-a-match}

- `unresolved` — 存在真实锁内容，但无法离线解析。它永不比较为相等，**包括与自身比较**，因此未访问本地镜像而生成的锁会报告 `LOCK-006`，直到摘要解析成功（无法解析的 **include** 摘要同样报告 `LOCK-005`，无法解析的 **script** 摘要报告 `LOCK-008`）。
- `unavailable` — 后端完全不提供可锁定内容（`system`）。它仅与 `unavailable` 比较为相等。

脚本内容沿用同一策略：当前规则声明了可静态解析的脚本而锁未固定该脚本时，属于 `LOCK-008` 漂移，绝不会静默通过。`script` 条目在 `oxo-flow.lock/v1` 内是增量添加的，并且对没有脚本的规则省略，因此无脚本工作流的锁会保留其原有的精确字节和摘要；在此字段存在之前写入的锁必须重新生成一次（审查差异），之后脚本工作流才能在 `--locked` 下运行。

验证覆盖当前调用所声明的规则。部分执行（`--samples`、`--target`、`--module`、`when` 剪枝）不属于漂移；真正被移除的规则会由工作流内容哈希捕获（`LOCK-002`）。

## CI 示例 {#ci-example}

```bash
oxo-flow lock --check my_pipeline.oxoflow
```

机器可读形式：

```bash
oxo-flow lock --check --json my_pipeline.oxoflow
```

```json
{
  "command": "lock",
  "mode": "check",
  "workflow": "my_pipeline.oxoflow",
  "lock": "oxo-flow.lock",
  "ok": false,
  "lock_digest": "sha256:…",
  "findings": [
    {
      "code": "LOCK-002",
      "subject": "workflow.content_sha256",
      "expected": "sha256:…",
      "actual": "sha256:…",
      "message": "the workflow file's bytes changed since the lock was generated"
    }
  ]
}
```

## 相关 {#related}

- [`run`](run.md) — `--locked` 强制执行与检查点记录
- [`provenance`](provenance.md) — verify 与 attestations 中记录的锁摘要
- [`publish`](publish.md) — bundle 锁文件是另一种机制；工作流锁不会自动打包
- [`environment-system`](../reference/environment-system.md) — 每条规则的环境标识如何派生
- [`workflow-format`](../reference/workflow-format.md#engine-runtime-disk-pressure-guard)
  — `[engine] locked`
