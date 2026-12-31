# `oxo-flow env` {#oxo-flow-env}

!!! info "中文翻译说明"
    本页由 coding agent 直接依据英文原文逐页翻译；命令、代码、路径和诊断标识符保持不变。如语义存在疑问，请以英文原文为准；欢迎提交术语或译文修正。

    [阅读英文原文](https://oxo-flow-docs.invalid/latest/commands/env/)

管理软件环境。它提供子命令，用于列出可用后端、检查工作流环境要求，以及维护共享环境存储。

---

## 用法 {#usage}

```
oxo-flow env <SUBCOMMAND>
```

---

## 子命令 {#subcommands}

### `env list` {#env-list}

列出可用的环境后端，或列出工作流中定义的环境。

```bash
oxo-flow env list [WORKFLOW] [--json]
```

不带参数调用时，列出系统上检测到的所有后端。
给定工作流文件时，列出每条规则实际运行所在的环境。解析遵循运行自身的优先级——`env_group` → 规则的
`environment` → `[defaults] environment`——因此继承默认值的规则会报告运行将引导的后端，而不是
`system`。`run` 和 `dry-run` 会在调度前将同一解析后的规格折叠到每条规则上，因此列表与执行的后端
不会不一致。即使规则同时声明 `env_group` 和冲突的内联 `environment`，组也会在两个界面上都胜出。解析为无环境的规则
报告为 `system`。

**输出：**

```
oxo-flow v0.39.0 — Rust-native bioinformatics pipeline engine
https://github.com/Traitome/oxo-flow
Available environment backends:
  ✓ conda
  ✓ docker
  ✓ singularity
  ✓ venv
```

两行横幅仅在交互式终端中打印。所有这些输出都发送到 **stderr**；请使用 `2>` 或 `2>&1` 捕获，stdout 保持为空。

**`--json` 输出**：传入 `--json` 以改为向 stdout 输出一份机器可读
文档。没有工作流时，`backends` 数组被填充
且 `rules` 为空；有工作流时则相反。`resolved_binary` 仅在解析器指明其将调用的二进制文件时出现（conda 系列）。

```bash
oxo-flow env list --json
```

```json
{
  "command": "env list",
  "backends": [
    { "name": "system", "available": true },
    { "name": "conda", "available": true, "resolved_binary": "conda" },
    { "name": "venv", "available": true }
  ],
  "rules": []
}
```

```bash
oxo-flow env list pipeline.oxoflow --json
```

```json
{
  "command": "env list",
  "workflow": "pipeline.oxoflow",
  "backends": [],
  "rules": [
    { "name": "align", "backend": "conda" },
    { "name": "call_variants", "backend": "docker" }
  ]
}
```

`backend` 反映工作流 `prefer` 顺序和操作员偏好（`OXO_FLOW_ENV_PREFER` > `[cluster]
environment_prefer`，问题 #1605）下的静态选择。`env check` 还会探测主机
可用性，并报告在此主机上选中的候选。

**失败行为**：`env list <workflow>` 对 E026 无效的
环境规格执行失败关闭，而不是为不可运行的规格呈现选中的后端。它应用与 `run`/`dry-run`
及锁计划门禁相同的共享发现，覆盖 `env_groups`、`[defaults].environment`、每条规则的
有效环境以及 `[[references]]` 环境：多个后端但无 `prefer`、未知/重复/空选择的 `prefer`、`modules`
与另一后端组合，或操作员偏好排除了所有已声明后端。文本路径会将 `[E026]` 诊断打印到 stderr 并以
`1` 退出，且不输出任何 `✓ rule [backend]` 行；`--json` 则在 stdout 上发出共享
失败信封并以 `1` 退出：

```json
{
  "command": "env list",
  "workflow": "pipeline.oxoflow",
  "errors": [
    {
      "code": "E026",
      "message": "[E026] align: environment declares multiple backends (conda, docker) without an explicit `prefer` order — …"
    }
  ]
}
```

参考构建环境由同一门禁验证，即使列表行是按规则给出的。缺失的工作流文件（`NOT_FOUND`）、解析错误（`PARSE`）
和无效的操作员偏好列表（`ERROR`）在 `--json` 下使用相同的信封。

### `env check` {#env-check}

检查工作流文件中声明的所有环境是否有效，以及其后端是否可用。每条规则的环境按运行使用的相同优先级解析（`env_group` → 规则 `environment` → `[defaults] environment`），并使用与 `run` 相同的 `prefer` / 操作员偏好规则进行选择。因此，继承默认值的规则会针对实际执行的后端进行验证。

它是**静态检查**：验证后端可用性以及声明的文件型规范是否存在，但不会创建、求解或安装环境。环境创建——求解器解析、包下载以及 Anaconda 服务条款接受——只在运行期由首次 `run` 验证；因此 `env check` 通过并不保证创建能成功（参见 [Conda 环境创建失败并报 Anaconda 服务条款（ToS）错误](../how-to/troubleshooting.md#conda-environment-creation-fails-with-anaconda-terms-of-service-tos-error)）。文本输出和 JSON 文档都会携带说明这一点的 `note`。

对于 `modules` 后端，检查是主机感知的，并在与执行相同的规则
shell 环境策略下运行（`env_clear` + `PATH`/`HOME`/`LANG`/
`LC_*`、`OXO_FLOW_ENV_PASSTHROUGH`，以及规则声明的 `envvars`）。每个
声明的模块都通过主机模块系统按声明顺序依次加载（加载与规则包装器相同的初始化链；优先使用
已加载的 `module` 函数，然后是 `$LMOD_CMD`，再是 `modulecmd`），同时检查
退出状态和捕获的失败诊断（旧版包装器可能退出 0
同时打印 `Unable to locate a modulefile ...`、`ERROR:150` 冲突、
`ERROR:102` Tcl 失败、先决条件错误、模块系统损坏消息，或规范包装器诊断，例如 `command not found`、
`not found`、`no such`、`bad shell`、`bad option`、`not loaded`、`missing`，
或 `unavailable`）。主机无法解析的模块会失败关闭，并在规则的 `error` 中指明模块
和原因。探测按规则环境 + 初始化选择 + 模块列表缓存，并受
`OXO_FLOW_MODULE_PROBE_TIMEOUT_SECS` 限制（默认 30 秒，上限 86400 秒）。已找到但损坏的模块包装器（非零退出且版本正文无效、
输出为空，或出现错误词而非版本横幅）会按此报告——版本探测要求版本形态的响应
（`Modules Release`、`VERSION=`、Lmod/Lua，或与数字配对的版本关键词，例如 `Modules 5.0`；裸数字会被拒绝），拒绝裸错误
词，并根据 shell 优先探测的退出状态检测仅直接形式的 `modulecmd`。旧版 Environment Modules 3.x 会被接受，其 `module --version` 退出 1 但仍
打印有效的 `VERSION=...` 正文。良性加载横幅
（例如 `requires glibc/2.28`、带成功标记且无失败上下文的 `depends on glibc/2.28`、`no error`、`conflict resolved`、
`conflicts have been resolved`、`fail-safe`，或任一侧计数为零
例如 `0 errors`/`errors: 0` 和 `0 failures`/`failures: 0`）不会
被视为失败，而 `ERROR:` 代码、裸冲突/先决条件措辞
（例如 `conflicts with` 或 `depends on`）以及模块系统损坏
消息即使在退出 0 时也会失败。没有模块系统的主机保留现有的后端不可用诊断。没有工作流时，
全局后端可用性需要一次有意义的版本探测，并且除非通过规则 shell 策略传入，否则不会读取环境中的
`MODULEPATH`。

```bash
oxo-flow env check [WORKFLOW] [--json]
```

| 参数 | 描述 |
|---|---|
| `[WORKFLOW]` | 可选的 `.oxoflow` 工作流文件路径。如果省略，则改为检查系统范围的后端可用性。 |

**输出（全部有效）：**

```
  ✓ align (conda)
  ✓ call_variants (docker)
  ✓ annotate (singularity)
Note: env check is a static check — it verifies backend availability and declared spec files, not environment creation; creation (solver resolution, downloads, and Anaconda Terms of Service acceptance) is verified only at run time, by the first run.
```

没有工作流时，每个可用后端还会指明运行将解析到的二进制文件。引擎优先选择 `mamba` → `micromamba` → `conda`；因此在安装了多个 conda 系列环境的机器上，实际调用的是解析出的二进制文件：

```
Environment backend availability:
  ✓ mamba (resolved: micromamba)
  ✓ conda
  ✗ docker (not found)
Note: env check is a static check — it verifies backend availability and declared spec files, not environment creation; creation (solver resolution, downloads, and Anaconda Terms of Service acceptance) is verified only at run time, by the first run.
```

**`--json` 输出**：使用 `--json` 时，`env check` 会输出一份
文档，其中包含每条规则的判定（`rules[].ok`，以及规则失败时的 `rules[].error`）和顶层的 `all_ok` 摘要。退出码会保留：失败的检查仍以 `1` 退出，因此 `all_ok` 与进程状态一致。文档还会携带一条信息性 `note`，说明该检查是静态的、环境创建只在运行期验证；它绝不影响 `all_ok` 或退出码。无法加载工作流时（文件缺失 → `NOT_FOUND`、TOML 语法错误 → `PARSE`、无效的操作员偏好列表 → `ERROR`），`env check --json` 与 `env list` 一样输出包含 `errors[]` 的共享失败信封，而不是伪造判定文档。静态 E026 问题（多后端未声明 `prefer`、`prefer` 无效、`modules` 与其他后端混用、操作员偏好排除全部声明后端）仍按上述方式作为逐规则检查结果报告：相应规则 `ok` 为 `false`、`all_ok` 为 `false`、退出码 `1`。

```bash
oxo-flow env check pipeline.oxoflow --json
```

```json
{
  "command": "env check",
  "workflow": "pipeline.oxoflow",
  "all_ok": false,
  "note": "env check is a static check — it verifies backend availability and declared spec files, not environment creation; creation (solver resolution, downloads, and Anaconda Terms of Service acceptance) is verified only at run time, by the first run.",
  "backends": [],
  "rules": [
    { "name": "align", "backend": "conda", "ok": true },
    {
      "name": "call_variants",
      "backend": "docker",
      "ok": false,
      "error": "environment error (docker): docker is not installed or not in PATH"
    }
  ]
}
```

没有工作流时，`--json` 改为报告后端可用性
（`backends[]` 已填充，`rules` 为空），且 `all_ok` 保持为 `true`——可用性
仅供参考，与文本路径的退出 `0` 一致。

失败的 `modules` 规则会在 `error` 中报告无法解析的模块名，其
`ok`/`all_ok`/退出码判定与文本路径一致：

```json
{
  "command": "env check",
  "workflow": "pipeline.oxoflow",
  "all_ok": false,
  "note": "env check is a static check — it verifies backend availability and declared spec files, not environment creation; creation (solver resolution, downloads, and Anaconda Terms of Service acceptance) is verified only at run time, by the first run.",
  "backends": [],
  "rules": [
    {
      "name": "align",
      "backend": "modules",
      "ok": false,
      "error": "environment error (modules): unresolvable module(s) for the host module system: 'samtools/9.9' (module load exited with status 1) — check the declared module name(s), MODULEPATH, and rule envvars"
    }
  ]
}
```

```bash
oxo-flow env check --json
```

### `env create` {#env-create}

从规格文件创建新环境。

```bash
oxo-flow env create [OPTIONS] <SPEC>
```

| 参数 | 描述 |
|---|---|
| `<SPEC>` | 环境规格文件的路径（`.yaml`/`.yml`、`.toml`、`.lock`） |

| 选项 | 短选项 | 描述 |
|---|---|---|
| `--name` | `-n` | 所创建环境的自定义名称（默认：从规格文件名派生） |
| `--ai` | — | 根据自然语言描述生成环境规格（SPEC 为描述） |
| `--backend` | — | 要生成的环境后端：conda（YAML）或 pixi（TOML）。默认：从规格的扩展名推断，或使用 `--ai` 时为 conda |

**输出（缺少后端）：**

```
  ✓ align (conda)
  ✗ call_variants — environment error (docker): docker is not installed or not in PATH
```

### `env gc` {#env-gc}

检查并清理**按需启用**的共享环境存储。

该存储**默认禁用**。工作流是自包含的，其 pixi/venv 环境会像任何其他产物一样在工作流树内实体化——该树本身仍可复制、移动和删除。

将 `OXO_FLOW_ENV_STORE` 设置为非空路径即**激活**该存储（位置即激活）。启用后，pixi 和 venv 环境会按**每个内容键一次**在存储根目录下实体化。引擎已在使用的树内位置（清单旁的 `.pixi`、venv 目录）会变为指向该存储的符号链接，因此像 `pixi run --manifest-path` 和 `source .venv/bin/activate` 这样的封装仍可保持不变地工作。在多个流水线检出中重复运行时，会复用同一环境，而不是按树重新下载和重新构建。损坏的链接（例如存储目录已被删除）会在下次运行时自动检测：缓存条目失效，悬空的树内符号链接被解除，环境会重新构建，无需人工干预。

```bash
oxo-flow env gc [--min-age-days N] [--dry-run]
```

| 选项 | 默认值 | 描述 |
|---|---|---|
| `--min-age-days` | `90` | 未被引用的存储目录可被删除前的最小存在时间（mtime） |
| `--dry-run` | off | 报告将被删除的内容而不触碰任何东西 |

存储禁用时（未设置 `OXO_FLOW_ENV_STORE`），`env gc` 会打印一条提示并退出——没有可收集的内容。

**环境所在位置（存储已启用）：**

- 存储根目录：正是 `OXO_FLOW_ENV_STORE` 指向的路径——没有隐式默认值；该环境变量是进程级的，因此在多用户服务器上，每个选择启用的用户都会获得自己的存储，除非运维人员有意将所有人指向一个共享文件系统路径
- 每个环境：`<root>/<backend>-<sha256-16hex of its content key>`（例如 `pixi-3f2a…`）
- 工作流树：一个指向存储的符号链接（pixi 规则为 `.pixi`，venv 规则为 venv 路径）

**`env gc` 会删除什么：**

- 仅删除**未被任何已发现的运行检查点引用**、且早于 `--min-age-days` 的存储目录（`.oxo-flow/checkpoint.json` 中的 `env_store_refs`）
- 检查点发现仅覆盖当前工作流目录——共享该存储的其他工作树/工作目录中的运行对 GC 不可见，并且**仅由存在时间门槛**保护。90 天默认值正是为此设定：它应远高于共享该存储的任何工作目录中两次运行之间的最长间隔；在实际收集前，请始终检查 `--dry-run` 的输出
- 被引用的目录始终保留——正在运行或可恢复的运行会保留其环境
- 较新的目录即使残缺/不完整也会保留：新出现的残缺目录可能是并发运行正处于设置过程中，因此存在时间门槛也会保护这些目录
- 删除仍需要的环境是可恢复的：下次运行会检测到损坏的链接并重新构建

```bash
# Preview
OXO_FLOW_ENV_STORE=~/.cache/oxo-flow/envs oxo-flow env gc --dry-run

Shared environment store: /home/user/.cache/oxo-flow/envs (3 env dirs)
  pixi-3f2a91b0c4d5e6f7 [pixi] referenced by a checkpoint — kept
      1.2 GiB /home/user/.cache/oxo-flow/envs/pixi-3f2a91b0c4d5e6f7
  venv-8b7c6d5e4f3a2b1c [venv] unreferenced and old enough — eligible
      310.4 MiB /home/user/.cache/oxo-flow/envs/venv-8b7c6d5e4f3a2b1c

Summary: 1 store dir(s) would be deleted, freeing ~310.4 MiB (dry run — nothing touched)
```

**说明：**

- GC 发现覆盖你运行所在工作目录的检查点（`.oxo-flow/checkpoint.json`）；其他树中的运行由存在时间门槛保护。当多个工作树共享一个存储时，请先查看 `--dry-run` 的输出，再实际运行
- `oxo-flow env gc` 只会在存储根目录内删除——绝不会跟随或移除工作流树符号链接，存储内容也绝不会被修改，只会删除整个目录
- 存储重新归位是尽力而为且非破坏性的：如果环境无法移入存储（跨设备、权限），运行会保留普通的树内环境，只是无法去重

---

## 选项 {#options}

| 选项 | 短选项 | 描述 |
|---|---|---|
| `--verbose` | `-v` | 启用调试级日志记录 |
| `--json` | — | 输出机器可读的 JSON 文档而不是文本。`env list` 和 `env check` 支持；`env create` 和 `env gc` 会拒绝 |

---

## 示例 {#examples}

```bash
# List available backends
oxo-flow env list

# Check a specific workflow
oxo-flow env check pipeline.oxoflow

# Machine-readable
oxo-flow env list pipeline.oxoflow --json
oxo-flow env check pipeline.oxoflow --json

# Opt into the shared env store for this shell session, then preview GC
export OXO_FLOW_ENV_STORE=~/.cache/oxo-flow/envs
oxo-flow env gc --dry-run
```

---

## 说明 {#notes}

- 如果任何环境验证失败，`env check` 会以代码 `1` 退出
- `env list <workflow>` 在环境规范为 E026 无效时以代码 `1` 退出（包括运维人员偏好排除项和 `[[references]]` 环境），并且不会为它们打印任何选定的后端；`--json` 会使用 `code: "E026"` 报告共享失败信封
- 该检查会验证后端可用性，**并且**验证所声明的文件型环境规范存在：`conda`/`mamba` YAML 文件和 `pixi` 清单会在其解析后的路径上执行 stat 检查（相对规范会相对于工作流文件所在目录解析）。静态规范文件检查仅适用于实际参与选择的候选——在 `prefer`/运维人员偏好下第一个主机可用的候选，或在没有可用候选时的每个合格候选（issue #1649）——因此未使用的回退项缺少规范不会使 `env check` 失败，而所选候选缺少规范或规范无效则会失败关闭。只有真正的**文件型本地**规范才会相对于该目录解析；内联 conda 包列表、裸环境名称（例如 `base`）以及远程 `conda` 定义（`https://…/environment.yaml`，由 conda 自行获取）会原样传给后端，不需要本地文件。未限定通道的内联包列表（`python=3.11 numpy`，不含 `channel::package` 标记）同样会被 `env check` 接受，但它不是后端用于创建环境的 `inline_conda_packages` 形式——它会被当作环境名称并在执行时失败，因此请为包限定通道（例如 `conda-forge::numpy`）以使用内联创建路径。缺少本地规范会使 `env check` 失败并给出解析后的路径，而不是在运行中途稍后以 conda 的 `EnvironmentFileNotFound` 形式暴露。该检查不会验证具名 conda 环境或 Docker 镜像是否已存在——它确认所需*类型*的环境管理器已安装。
- `env check` 是静态检查：绝不创建、求解或安装环境。环境创建——求解器解析、包下载以及 Anaconda 服务条款接受——只在运行期由首次 `run` 验证；文本输出和 `--json` 的 `note` 字段都会说明这一点。
- 在提交到集群之前运行 `env check`，以便尽早发现环境问题
- [`oxo-flow test --deep`](test.md#deep-checks-deep) 还会为每个环境定义候选报告警告 [D002](../reference/glossary.md#diagnostic-codes)，包括 venv 目录和 `venv_requirements` 文件（它们在运行时缺失是警告而非失败——设置步骤会跳过 `pip install`）
- 只有 **pixi** 和 **venv** 环境参与共享存储——这是设计使然，而非遗漏。基于名称的 Conda/mamba 环境已经位于共享中央前缀中（引擎的存储无法进一步去重它们），conda 前缀环境不可重定位（绝对路径已固化到环境中，因此移动会破坏激活），Docker 和 Singularity 会将镜像拉取到各自的注册表，而 HPC 模块由集群提供。有关存储维护，请参见 [`env gc`](#env-gc)
