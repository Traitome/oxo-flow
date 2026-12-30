# 部署模式 {#deployment-modes}

!!! info "中文翻译说明"
    本页由 coding agent 直接依据英文原文逐页翻译；命令、代码、路径和诊断标识符保持不变。如语义存在疑问，请以英文原文为准；欢迎提交术语或译文修正。

    [阅读英文原文](https://oxo-flow-docs.invalid/latest/how-to/deploy-modes/)

oxo-flow 通过单一二进制支持三种部署模式。请根据团队规模和基础设施选择合适的模式。

## 快速参考 {#quick-reference}

```bash
# Personal workstation (default)
oxo-flow serve

# Team server
oxo-flow serve --mode team

# HPC submit panel
oxo-flow serve --mode hpc
```

## 模式 1：个人（默认） {#mode-1-personal-default}

**适用场景**：你是唯一用户，在自己的机器上工作。

| 设置 | 值 |
|---------|-------|
| 网络 | `127.0.0.1:8080`（仅本地回环） |
| 数据库 | SQLite 文件（`oxo-flow.db`）——可通过 `DATABASE_URL` 覆盖 |
| 身份验证 | 无（单用户）——管理端点（用户、审计）遵循相同的本地回环信任模型 |
| 工作区 | `workspace/users/local_user/runs/<run_id>` |

```bash
# Start
oxo-flow serve

# With custom port
oxo-flow serve -p 9090

# Open browser
open http://localhost:8080
```

!!! warning "容器中的个人模式"

    个人模式始终绑定回环地址：它会强制回环 `127.0.0.1` 并在启动时发出警告，而不是绑定 `0.0.0.0`，因此个人模式下 `docker run -p 3000:3000` 无法访问：容器服务于自身的 `127.0.0.1:3000`，而发布的端口解析到容器的网络 IP。请使用 `--network host` 运行容器（此时 `OXO_FLOW_PORT` 指定主机端口），或使用团队模式并发布端口。出于这个原因，`docker compose` 默认已选择团队模式（Docker 镜像以 `OXO_FLOW_MODE=team` 运行独立的 `oxo-flow-web` 二进制）。

!!! note "两个入口，两个默认绑定地址"

    `oxo-flow serve` 默认 `127.0.0.1:8080`（本地优先的 CLI 工作流）；独立二进制 `oxo-flow-web`——Docker 镜像的入口——默认 `0.0.0.0:3000`，使发布的容器端口可达。这一差异是有意为之。两个入口共用同一 `effective_bind_host` 规则：个人模式在给定非回环 `--host` 时强制回环 `127.0.0.1` 并输出启动警告，团队/HPC 绑定配置的 `--host`，`OXO_FLOW_DEV_MODE=1` 在非回环主机上拒绝启动。

## 模式 2：团队 {#mode-2-team}

**适用场景**：多个用户共享一台服务器或云实例。

| 设置 | 值 |
|---------|-------|
| 网络 | 默认 `127.0.0.1:8080`——传入 `--host 0.0.0.0` 绑定所有接口 |
| 数据库 | SQLite（默认）或 PostgreSQL——见[数据库选择](#database-selection-database_url) |
| 运行执行 | SQLite 和 PostgreSQL 均有后端路由代码；CI 在真实 PostgreSQL 上冒烟验证 schema 初始化和核心 CRUD。2026-11-26 测试活动在一台主机上测量了双实例、分区、连接耗尽、重启、配额和所有者租约恢复；独立主机、生产规模、每查询超时和存储介质损坏仍未验证。团队模式的 OS 级租户边界为可选且失败关闭（`OXO_FLOW_WEB_SANDBOX=landlock`、`OXO_FLOW_WEB_ISOLATION=userns`）；两者均未设置时，只应向完全可信的工作流作者开放 |
| 身份验证 | 密码环境变量（`OXO_FLOW_ADMIN_PASSWORD` / `OXO_FLOW_USER_PASSWORD` / `OXO_FLOW_VIEWER_PASSWORD`）+ 可选 ORCID/GitHub OAuth |
| 工作区 | `workspace/users/<username>/runs/<run_id>` |

```bash
# Start with SQLite (default) and bind to all interfaces
oxo-flow serve --mode team --host 0.0.0.0

# Set auth credentials
export OXO_FLOW_ADMIN_PASSWORD=...
export OXO_FLOW_USER_PASSWORD=...
export OXO_FLOW_VIEWER_PASSWORD=...
export ORCID_CLIENT_ID=...
export ORCID_CLIENT_SECRET=...
# Test the ORCID flow against sandbox.orcid.org instead of production (optional)
# export ORCID_SANDBOX=1
export GITHUB_CLIENT_ID=...
export GITHUB_CLIENT_SECRET=...

oxo-flow serve --mode team
```

**身份验证**：基于角色的密码身份验证来自 `OXO_FLOW_*_PASSWORD` 环境变量（`OXO_FLOW_DEV_MODE=1` 时有开发模式回退）。配置客户端凭据后，ORCID 和 GitHub OAuth 可作为独立登录端点使用——这些机制之间没有自动回退链。

**用户管理**：除环境变量凭据外，在**用户**页面（或通过 `POST /api/users`）创建的账户会在数据库中保存 bcrypt 哈希密码，并通过同一个 `/api/auth/login` 端点登录。被审计的状态变更请求会写入审计条目，可在**审计**页面或通过 `GET /api/audit` 查看，其中记录操作用户和结果。显式只读计算 POST（流水线验证/解析/DAG/Lint/…、数据分析、报告提问/可视化）不记录——它们不改变任何状态。已保存流水线内容读取（`diff`/`export`/`search`）、参考基因组发现和数据验证会被记录（best-effort）：它们返回持久化的租户数据、探测主机文件系统或启动子进程。条目的持久性因操作而异：

- **安全相关操作**——身份验证尝试、用户/角色变更、机器密钥变更、运行创建和生命周期控制、流水线删除和共享授权、AI 提供方密钥变更、集群连接密钥、webhook 配置和许可证上传——**失败关闭**：如果无法写入行，请求返回 `500 AUDIT_WRITE_FAILED`，而不是确认操作成功。
- **信息性变更**——AI 提供方调用（翻译/解释/解读/优化/测试）、DAG 编辑、聊天，以及流水线创建/更新/分叉——写入失败时记录警告，但仍正常响应。

审计行在处理器**之前**写入（持久化的 `pending` 意图），并在处理器之后以观察到的结果完成，因此在变更与结果写入之间崩溃时，会留下 `pending` 行而不是没有行。REQUIRED-audit 的 `500` 仍表示操作**可能已经应用**——重试前请验证受影响资源，因为盲目重试可能重复产生效果。成功登录是由处理器拥有的 REQUIRED 行（中间件只能看到身份验证前的请求，若由它处理会错误归因）；会话在审计写入前持久化，因此登录 `500` 表示会话令牌可能已签发。对于中间件处理的每次被审计变更，即使数据库插入失败，结构化事件流也会发出 `audit` 事件。不要将缺少条目视为操作未发生的证明；也要检查结构化事件流。审计轨迹涵盖所有用户，在个人模式之外仅管理员可访问。

**审计链备份/恢复注意事项。** 每次审计写入还会在同一事务中追加不可变的 SHA-256 链式事件（`audit_chain` + 单行 `audit_chain_head`），而 `GET /api/audit/chain/verify` 会将篡改报告为 `ok:false` 发现。链与 `audit_logs` 存储在同一数据库中：

- 对整个数据库进行**一致性**备份/恢复会保留链，并能干净验证。
- **部分**恢复——只恢复 `audit_logs` 而未恢复 `audit_chain`（或旧链与新行并存）——会被报告为 `MISSING_LOG_ROW`、`UNCHAINED_LOG_ROW` 或 `HEAD_MISMATCH`。这说明功能正常工作，而不是验证器损坏；请一起恢复两个表（以及头行）。恢复时丢弃 `audit_chain_head` 行属于结构性问题，而非发现：两个端点都会返回 `500 DB_ERROR`，直到头记录恢复，且每次受审计写入都会失败关闭。
- 对整个数据库执行 `pg_dump`/`sqlite3 .backup` 是一致的；只复制日志表则不是。
- 在迁移或恢复前，导出（`GET /api/audit/chain/export`）并将文档归档到主机之外。此前保存的导出是检测实时链被整体、自一致重写的唯一方法。
- 删除用户会级联删除其 `audit_logs` 行，但不会删除不可变链，因此验证会针对这些行标记 `MISSING_LOG_ROW`；请与账户删除审计记录关联。在 PostgreSQL 上，导出期间并发删除用户可能落在快照的普通 `SELECT` 之间，对未篡改链显示**瞬态** `MISSING_LOG_ROW`（每条 READ COMMITTED 语句都会获取新快照）；删除提交后重新运行导出。
- **滚动升级**：共享数据库的旧服务器二进制写入审计行时不产生链事件。这些行会显示为 `UNCHAINED_LOG_ROW`（它们晚于第一个链事件）。在将验证视为干净之前停止旧实例，或接受这些发现，将其作为未链写入的真实记录。

参见[Web 系统架构 → 哈希链审计轨迹](../reference/web-system-architecture.md#hash-chained-audit-trail)和[`audit` 命令参考](../commands/audit.md)。

**工作区隔离**：
```
workspace/
└── users/
    └── <username>/
        └── runs/<run_id>/
```

## 模式 3：HPC {#mode-3-hpc}

**适用场景**：Web UI 作为提交面板；实际执行发生在集群上。

| 设置 | 值 |
|---------|-------|
| 网络 | 默认 `127.0.0.1:8080`——传入 `--host 0.0.0.0` 绑定所有接口 |
| 数据库 | SQLite 或 PostgreSQL——见[数据库选择](#database-selection-database_url) |
| 身份验证 | 与团队模式相同 |
| 执行器 | SLURM / PBS / LSF / SGE |
| 资源 | 由调度器管理 |

```bash
oxo-flow serve --mode hpc
```

**将应用连接到集群**（部署模型）：

- **应用任意位置，集群在别处。** Web UI 可运行在工作站、实验室门户服务器或任何云虚拟机上——无需位于集群内。集群执行发生在 CLI 运行的位置：SSH 登录登录节点（或直接在那里运行 CLI），使用 `oxo-flow cluster submit` / `oxo-flow run --profile cluster` 通过 SLURM/PBS/LSF/SGE 分发工作。
- **应用位于登录节点（`--mode hpc`）。** 当 Web 服务器本身运行在集群登录节点上时，HPC 模式会在启动时检测调度器（`sinfo`/`qstat`/`pbsnodes`/`bjobs`），并通过 `GET /api/hpc` 在 UI 中提供实时队列/分区状态。
- **应用挂载在子路径。** 在共享门户服务器上，可通过 `--base-path /oxo-flow` 将应用挂载到任意前缀下——路由器、SPA 和所有资源 URL 都会自动遵循挂载点（SPA 索引会在服务时注入 `<base>` 标签），因此无需重新构建即可与反向代理配合。

```bash
# App on the login node, mounted under /oxo-flow
oxo-flow serve --mode hpc --base-path /oxo-flow

# App on your workstation, cluster execution via the CLI on the login node
ssh login-node
oxo-flow cluster submit workflow.oxoflow -b slurm
```

## 切换模式 {#switching-modes}

```bash
# Environment variable (alternative to --mode flag)
export OXO_FLOW_MODE=team
oxo-flow serve
```

## 数据库选择（`DATABASE_URL`） {#database-selection-database_url}

所有服务入口——`oxo-flow serve`、独立的 `oxo-flow-web` 二进制和桌面应用——共享同一条数据库选择规则：`DATABASE_URL` 以 `postgres://`（或 `postgresql://`）开头时选择 PostgreSQL 后端；其他任何值（包括未设置，此时默认使用工作目录下的 `sqlite://oxo-flow.db`）均使用 SQLite。

```bash
# PostgreSQL (storage-backed web metadata and backend-routed run records)
export DATABASE_URL=postgres://oxo:secret@db.lab.example.edu:5432/oxo_flow
oxo-flow serve --mode team --host 0.0.0.0
```

有两项约束适用：

- **构建特性**：PostgreSQL 支持是编译时特性。发布的 Docker 镜像构建时**不包含**该特性——请使用 `cargo build --features postgres` 重新构建（或在自己的镜像中做等价配置）。在未包含该特性的构建上，`postgres://` 的 `DATABASE_URL` 会以明确错误中止启动，而不是静默回退。
- **运行执行**：`StorageBackend` trait 具有用于运行记录持久化的 PostgreSQL 代码路径，CI 已在真实服务器上冒烟验证 schema 引导和核心 CRUD。[2026-11-26 测试活动](https://github.com/Traitome/oxo-flow/blob/main/docs/superpowers/audits/postgres-two-instance-2026-11-26.md) 在一台主机上测量了双实例、分区、连接耗尽、正常/崩溃重启、每用户配额和所有者租约对账；独立物理主机、生产规模、每查询超时和存储介质损坏仍未验证。运行门禁与后端无关——任何已初始化后端均可通过，`503 RUNS_REQUIRE_STORAGE_BACKEND` 表示未初始化后端。
- **租户安全**：团队/HPC 授权不是 OS 或容器执行边界。普通工作流可以以服务器账户运行 shell 命令，并可能访问服务器环境密钥。在[多租户](#multi-tenancy) 所述工作区隔离之外补充自己的 OS 级隔离（专用服务用户、容器或类似机制）之前，不要邀请不受信任的租户。

## 启动验证 {#startup-verification}

启动时，oxo-flow 会打印版本横幅、服务模式和地址，以及 tracing 日志行：

```
oxo-flow v0.38.1 — Rust-native bioinformatics pipeline engine
Serve: Starting oxo-flow web server in personal mode on 127.0.0.1:8080
 INFO Logging initialized at logs
 INFO AI registry initialized: provider=disabled, model=default, enabled=false
 INFO Building router for mode: personal
 INFO Starting oxo-flow web server in personal mode on 127.0.0.1:8080
```

日志行在终端中带有时间戳，模式、主机和端口遵循 `--mode`/`--host`/`-p`。

横幅行是交互式终端装饰：当 stderr 被重定向时（`oxo-flow serve > serve.log 2>&1`、nohup、服务管理器），该行会被省略——仅凭日志行即可识别运行版本。

## 平台配置 {#platform-configuration}

服务器级设置、AI 默认值和 SSH 集群定义可以放在**平台配置文件**中——这是优先级最低的一层（CLI 参数 > 环境变量 > 配置文件 > 内置默认值）。文件依次从 `OXO_FLOW_CONFIG`、工作目录下的 `oxo-flow.web.toml`、`~/.config/oxo-flow/web.toml` 查找。

```toml
[server]
mode = "team"            # personal | team | hpc
host = "0.0.0.0"
port = 8080
base_path = "/oxoflow"   # sub-path mounts behind a reverse proxy

[ai]
provider = "deepseek"    # claude | openai | openai-responses | deepseek | ollama | disabled
api_url = "https://api.deepseek.com"
model = "deepseek-v4-pro"
temperature = 0.2        # sampling temperature: finite number 0.0-2.0
api_key_env = "DEEPSEEK_API_KEY"   # secrets stay in env vars, never inline

[[clusters]]
id = "lab-slurm"                  # stable key (import is idempotent)
name = "Lab SLURM cluster"
ssh_host = "login.lab.example.edu"
ssh_port = 22
ssh_user = "bioinf"
ssh_key = "~/.ssh/id_ed25519"
scheduler = "slurm"               # auto | slurm | pbs | lsf | sge
remote_dir = "~/oxo-flow-jobs"
```

相同的选项也可在运行时通过**集群与服务器**页面编辑：添加 SSH 端点并按**探测**——服务器会执行真实 SSH 往返（BatchMode；8 秒连接超时、ServerAlive 保活，以及 30 秒整体探测期限），报告远程主机名，并检测调度器（`slurm`/`pbs`/`lsf`/`sge`）及其版本。其他 Web SSH 调用也有期限：单条远程命令（启动、轮询、取消）为 60 秒，暂存为 300 秒，结果拉取为 600 秒；超时会杀死 ssh 子进程，并让调用进入既有的探测/启动/拉取错误路径。配置文件中的未知字段会被明确拒绝，而不是静默忽略。

对于 `[ai]`，该文件在环境检测之后作为启动层应用。自动检测的 shell 凭据（`OPENAI_API_KEY`、`OLLAMA_HOST`……）不是显式提供方选择，因此不会阻止文件中的 `provider`、`api_url`、`model` 和 `temperature` 生效；显式 `OXO_FLOW_AI_PROVIDER` 仍优先于文件。`provider` 值选择线格式协议：`openai`（Chat Completions）、`openai-responses`（Responses API）、`claude`（Anthropic Messages）、`deepseek`、`ollama` 或 `disabled`；设置页面提供相同选项，包括 **OpenAI Responses API**。未设置 `provider` 时，文件中的 `api_url`、`model`、`temperature` 和 `api_key_env` 会覆盖环境、保存配置或自动检测所选择的提供方（无可用提供方时不构建任何后端）。平台文件拥有采样温度：移除 `temperature`（或整个 `[ai]` 段）会把运行时和持久化值重置为提供方默认值，之后设置保存或 DB 恢复都无法将其恢复。DB 持久化设置随后应用，覆盖文件的 `provider`、`api_url`、`model` 和凭据，同时保留已应用的 temperature——DB 行没有 temperature 列，设置保存也不传 temperature。切换提供方时绝不会把上一个提供方保存的 API 密钥带过去；`api_key_env` 必须指向新提供方的凭据。这些 Web 层级都不会改写 CLI 配置文件 `~/.oxo-flow/ai_config.json` 的 `provider`、`api_url`、`model` 或 `api_key`：每次源自 Web 的重配置（包括此启动 `[ai]` 层级、设置保存和 DB 恢复）只持久化该文件的采样 `temperature` 字段（issue #1785）。`temperature` 必须是 0 到 2 之间的有限数字；无效值会使平台配置解析失败（该文件记录日志后被忽略）。空白可选值遵循“空即未设置”契约：纯空白 `api_key_env` 被忽略，未设置/空白的被引用环境变量不提供密钥，空白 `api_url`/`model` 变为未设置。

## 多租户 {#multi-tenancy}

团队/HPC 模式将每个资源限定到执行操作的用户：

- **所有权**：运行和流水线归会话用户所有；外部资源返回 404（绝不泄露存在性）。管理员可查看和控制一切；查看者/访客只能读取工作区可见的流水线。
- **匿名访问面**：`/api/system`、`/api/metrics`、`/api/ai/test` 和 `/api/hpc` 需要身份验证；`GET /api/ai/config` 保持公开；`/api/events` 需要来自 `POST /api/events/ticket` 的一次性 `?ticket=`（EventSource 无法设置请求头），且只流式传输订阅者自己的运行；`/api/share/{token}` 按设计公开（令牌即凭据）。
- **环境密码登录**自动创建真实用户行（此前任何用户名都共享 `default` 伪用户身份）。
- **API 密钥**（`X-API-Key: oxo_…`）是一等机器凭据，具有所有者的精确权限；以哈希存储，可即时撤销。
- **共享基础设施**：在个人模式之外，服务器 AI 提供方、webhook 端点和 SSH 集群连接由管理员管理。

### 本地运行的执行边界 {#execution-boundary-for-local-runs}

目录限定不是 OS 边界。Web 生成子进程的路径始终从子进程剥离服务器环境（不含 `DATABASE_URL`、主密钥、提供方/MCP 凭据或登录密码），而可选、失败关闭的内核模式为本地执行运行增加真实隔离：

- `OXO_FLOW_WEB_SANDBOX=landlock`（Linux 5.13+）——Landlock 规则集拒绝访问 `/proc`、`/sys`、`/etc`、服务器 `$HOME`、工作区根目录和其他租户的工作目录；在 6.7+ 内核上拒绝 TCP。当租户规则不得读取主机文件时，应使用此模式。
- `OXO_FLOW_WEB_ISOLATION=userns`——CLI 在每次运行的用户 + PID 命名空间中运行（内部为 root，外部为服务器 uid；私有 `/proc`；运行不能向主机/兄弟进程发送信号或查看它们，但主机侧信号仍能到达它——取消功能正是依赖这一点）。它**不**限制文件系统或网络；每次只运行一种模式。
- `OXO_FLOW_WEB_ISOLATION=cgroupv2-uid`（原型，等待安全审查）——组合覆盖命名空间无法覆盖的维度：从保留池为每次运行分配专用 uid、每次运行一个 cgroup v2（内存/pids——租户内存激增会在自己的 cgroup 内被 OOM 终止），以及工作目录/临时目录约束（工作目录权限 `0700`，归运行 uid 所有；工作目录内部的 `HOME`/`TMPDIR`）。其他租户的工作目录不可读，其进程不可发信号；每个租户拥有自己的每 uid `RLIMIT_NPROC` 预算。

`userns` 需要主机支持非特权用户命名空间。Ubuntu 24.04 默认禁止它们。请通过 AppArmor 配置文件授予服务器二进制权限，而不是放宽全主机 sysctl：

```text
# /etc/apparmor.d/oxo-flow-userns
abi <abi/4.0>,
include <tunables/global>

profile oxo-flow-userns /usr/local/bin/oxo-flow-web flags=(unconfined) {
  userns,
}
```

```bash
sudo apparmor_parser -r /etc/apparmor.d/oxo-flow-userns
```

服务器会在首次运行前探测确切的 `unshare --user --map-root-user --pid --fork
--mount-proc --kill-child=SIGTERM -- true` 调用，并缓存成功判定；失败的探测会在下次生成子进程时重试。如果无法安装该模式，生成子进程会被拒绝，并给出修复方法——绝不会静默地在无隔离状态下运行。所有模式仅适用于**本地**运行；集群/远程运行在远程主机上执行，受该主机控制措施约束。已执行与残余风险矩阵见[Web API 参考](../reference/web-api.md#per-run-user-pid-namespace-isolation)，其中包括如实说明的残余风险（单 uid 映射、`RLIMIT_NPROC` 按真实 uid 计数、UDP/ICMP、仅命名空间模式不限制文件）。

`cgroupv2-uid` 带有明确的**特权契约**：服务器必须以 root 运行（它创建 cgroup、chown 工作目录并应用 uid），且必须安装 util-linux `setpriv`。请一次性准备主机：

```bash
# Reserve a numeric uid pool — accounts NOT created; the uids must be free
# (the probe refuses a range that overlaps /etc/passwd).
# Example: 24000-24015 (16 concurrent isolated runs).

# Give the server a delegation root it can create per-run cgroups under.
sudo mkdir -p /sys/fs/cgroup/oxo-flow   # or let the server create it

# Run the server as root (systemd unit with User=root, or a container with
# the cgroup filesystem mounted and writable).
```

在设置 `OXO_FLOW_WEB_ISOLATION=cgroupv2-uid` 的同时，设置 `OXO_FLOW_RUN_UID_POOL=24000-24015`（以及可选的 `OXO_FLOW_RUN_GID`、`OXO_FLOW_CGROUP_MEMORY_MAX`、`OXO_FLOW_CGROUP_PIDS_MAX`、`OXO_FLOW_CGROUP_CPU_MAX`、`OXO_FLOW_CGROUP_ROOT`）。探测会在首次生成子进程前验证 cgroup v2 层级、根目录、`setpriv` 和委派根目录，任何项缺失时都会拒绝并给出修复方法。此模式是**原型**（issue #1520 OPT-20），等待安全审查：该边界保护租户彼此隔离，而不保护租户免受特权服务器影响；uid 池按服务器进程划分，服务器崩溃会遗留该运行的 cgroup 目录，直到手动删除。

## 服务器数据布局（`OXO_FLOW_WORKSPACE`） {#server-data-layout-oxo_flow_workspace}

Web 服务器将所有用户限定数据保存在一个工作区根目录 `OXO_FLOW_WORKSPACE` 下（默认是服务器进程 cwd 下的相对目录 `workspace/`）：

- `users/<username>/inputs/`——通过 `POST /api/files` 上传的文件；在创建运行时镜像到每个新运行的工作目录（`POST /api/runs` 会将 `include_files` 直接放入运行目录，不触碰 `inputs/`）
- `users/<username>/runs/<run_id>/`——每次运行各自的不可变工作目录（生成的 CLI 在这里运行；工作流快照、检查点、日志、输出和环境都位于其下）。每次创建请求——包括针对已保存流水线的创建——都会获得新目录，因此后续运行绝不会覆盖较早运行的产物）；只有 `retry`/`resume-checkpoint` 继续使用其前身的目录。
- `users/<username>/pipelines/<pipeline_id>/`——早期运行的旧式工作目录。新创建不再使用它，但重试或恢复升级前创建的运行时，仍会写入这里记录的该运行工作目录。只要可能重试升级前运行，就保留此树；只有在这些运行不再需要后才归档

用户名和运行 ID 在拼接根目录之前会经过路径穿越验证。在容器或 systemd 部署中，请将 `OXO_FLOW_WORKSPACE` 指向持久卷——否则从不同 cwd 启动服务器会静默看不到以前的运行。工作区根目录仅为服务器级配置，没有每用户覆盖项。

## 每用户 AI 凭据 {#per-user-ai-credentials}

每个面向用户的 AI 调用（聊天、翻译、解释、解读、优化）都会在回退到共享运行时之前，解析**执行操作用户自己保存的提供方**（`PUT /api/ai/config/user`）：

- 每次调用的解析顺序：用户行可用时使用用户行 → 无行或行为 `disabled` 时使用共享运行时（服务器级提供方或环境变量）；需要密钥的非 disabled 行若没有可用密钥则失败关闭（`503 AI_NOT_CONFIGURED`），而不是借用共享密钥
- 非管理员保存的密钥**绝不会重新配置共享运行时**——它按用户缓存，并在每次配置写入时失效
- 空密钥契约在两种模式下都适用于 `PUT /api/ai/config/user`：需要密钥的提供方以 `400 AI_KEY_REQUIRED` 拒绝空密钥，除非已存行是同一提供方且其解密密钥非空；切换提供方绝不沿用旧密钥；无密钥的 `ollama` 和 `disabled` 存储空凭据
- `GET /api/ai/config/user` 从解密后的凭据报告 `api_key_set` 和 `is_configured`（无密钥的 `ollama` 视为已配置，`disabled` 不是）；无行的用户镜像共享运行时
- 服务器级写入（`POST /api/ai/config`、`PUT /api/ai/config/server`）在个人模式之外仍仅限管理员，并使所有每用户回退配置失效

## 测试与开发 {#testing-development}

`OXO_FLOW_DISABLE_RATE_LIMIT=1` 禁用每 IP 速率限制器——浏览器 e2e 套件（以及任何本地自动化）会合理超过 100 请求/分钟预算，因此必须设置它。切勿在团队/HPC 生产服务器上设置：该限制器是暴力破解防护。

## 运行控制状态（所有模式） {#run-control-status-all-modes}

运行控制使用进程信号，但生命周期真实性仍为原型级别：

- **取消**先尝试 SIGTERM，宽限期后针对运行进程组尝试 SIGKILL。取消错误和与完成状态的竞争尚未通过单调 compare-and-set 状态转换进行协调。
- **暂停/恢复**发送 SIGSTOP/SIGCONT，但持久化失败和进程组缺失可能使数据库状态与进程不一致。
- **崩溃重启**在 SQLite 上按 pid 探测并重新挂接未完成运行（每个数据库文件一个 Web 进程：SQLite 恢复会强制接管存活行）；在 PostgreSQL 上，运行携带所有者租约（`owner_instance`/`heartbeat_at`，注册执行器 guard 期间每 10 秒续期——在认领时、生成子进程前暂存之前创建——TTL 90 秒），30 秒 reaper 会终结 Web 进程已死亡的存活运行，只读归因包装器的 `.exit-code`，且仅当它晚于该运行的 `started_at` 时才采用（复用工作目录的前身记录会被拒绝；对于远程运行，没有前身记录存活，拉取记录的 mtime 来自提交主机时钟，因此在时钟偏移下不是可靠的新鲜度信号——这是已记录的残余风险）。只有在终止状态写入成功后，记录才会被移除，因此瞬态写入失败会在下一轮扫描重试。进程绝不会回收它仍监控的行，但会回收自己未监控的行；租约前记录会被跳过。租约并不能证明每种竞争都安全：孤立 CLI 不会被发送信号，与数据库分区超过 TTL 的存活所有者可能被另一实例终结，租约比较假设松散同步的时钟（仅在一台主机上测量过）。Reaper 终结不写审计行（它没有执行用户）。

不要将这些控制描述为崩溃一致或合规级别；在根据工作区文件验证之前，请将崩溃/重启竞争下写入的运行记录视为临时记录。

## 生产部署 {#production-deployment}

生产服务由两部分组成：受监管的服务，以及当用户通过网络访问服务器时置于其前的反向代理。

### systemd 服务 {#systemd-service}

```ini
# /etc/systemd/system/oxo-flow.service
[Unit]
Description=oxo-flow web server
After=network-online.target
Wants=network-online.target

[Service]
Type=simple
User=oxo
Group=oxo
WorkingDirectory=/opt/oxo-flow
EnvironmentFile=-/etc/oxo-flow/server.env
ExecStart=/usr/local/bin/oxo-flow serve
Restart=on-failure
RestartSec=2
TimeoutStopSec=15

[Install]
WantedBy=multi-user.target
```

将秘密保存在 EnvironmentFile（`chmod 600`）中，绝不内联到单元文件：

```bash
# /etc/oxo-flow/server.env
OXO_FLOW_MODE=team
OXO_FLOW_HOST=127.0.0.1
OXO_FLOW_ADMIN_PASSWORD=…
DEEPSEEK_API_KEY=…
```

停止服务（`systemctl stop oxo-flow`）会发送 SIGTERM；服务器排空连接并退出。在途运行不会被强制终止。计划停止前请从 UI 取消它们并验证终止状态；重启恢复尚未获得无人值守生产使用资格（见[运行控制状态](#run-control-status-all-modes)）。

### nginx 反向代理 {#nginx-reverse-proxy}

在反向代理之后，每个请求到达 oxo-flow 时，传输对端都是代理自身 IP——速率限制器会将所有客户端归入同一个共享桶（单个滥用者就能锁定所有人）。设置 `OXO_FLOW_TRUSTED_PROXY=1`，让限制器改为基于转发的 `X-Forwarded-For` / `X-Real-IP` 请求头计数。只有当前置代理在**每个**请求上**覆盖**这些请求头时才启用（下面两种配置都通过 `X-Real-IP $remote_addr` 实现）；如果客户端可以不经过代理直接访问服务器，调用者就能伪造请求头并绕过限制器。

```nginx
server {
    listen 80;
    server_name flows.lab.example.edu;

    location /oxo-flow/ {
        proxy_pass http://127.0.0.1:8080;   # no trailing slash: keep the mount prefix
        proxy_http_version 1.1;
        proxy_set_header Host $host;
        proxy_set_header X-Real-IP $remote_addr;
        proxy_set_header X-Forwarded-For $proxy_add_x_forwarded_for;
        proxy_set_header X-Forwarded-Proto $scheme;
        # Server-Sent Events (/api/events) require unbuffered streaming.
        proxy_buffering off;
        proxy_read_timeout 300s;
    }
}
```

使用匹配的挂载点和可信代理标志启动应用（限制器随后读取上述配置设置的请求头）：

```bash
oxo-flow serve --mode team --base-path /oxo-flow
```

```bash
# /etc/oxo-flow/server.env (append)
OXO_FLOW_TRUSTED_PROXY=1
```

对于终止 TLS 的代理（常见公开部署），还要声明公开源站，使签发的共享 URL 如实反映传输方式——默认情况下，它们携带 `oxo+http://` 以及本地绑定主机/端口，从代理外部无法访问：

```bash
# /etc/oxo-flow/server.env (append) — public HTTPS entry point
OXO_FLOW_PUBLIC_URL=https://flows.lab.example.edu/oxo-flow
```

共享 URL 随后变为 `oxo+https://flows.lab.example.edu/oxo-flow/share/<token>`（见[协作](collaboration.md)）；导入 API 接受两种方案，因此以前签发的链接仍可用。

## 性能 {#performance}

服务器是原生二进制：没有解释器或 JVM 需要启动。启动主要耗费在进程初始化、绑定监听套接字和打开/初始化数据库上；空闲内存随加载的工作区（用户、流水线、运行历史）和数据库后端增长。本指南对任何模式都**不作启动时间或内存声明**——其他机器上发布的数字不能直接套用到你的机器。

请在实际使用的硬件上测量部署形态。在 Linux 上，以下命令报告达到健康状态的实际耗时和进程 RSS（若需要增长曲线而非单点，可随时间采样 RSS）：

```bash
start_ns=$(date +%s%N)
oxo-flow serve --mode personal --port 3000 &
server_pid=$!
if ! timeout 30 bash -c \
  'until curl --fail --silent http://127.0.0.1:3000/api/health >/dev/null; do sleep 0.1; done'
then
  echo "server did not become healthy within 30 s" >&2
  kill "$server_pid" 2>/dev/null || true
  exit 1
fi
echo "startup: $(( ($(date +%s%N) - start_ns) / 1000000 )) ms"
ps -o rss= -p "$server_pid"   # RSS in KiB at the first healthy answer
kill "$server_pid"
```

要获得服务器整个生命周期内的峰值 RSS，请在前台使用 GNU time 运行，并按 `Ctrl-C` 停止：

```bash
/usr/bin/time -v oxo-flow serve --mode personal --port 3000
```

相同方法适用于 `--mode team`/`--mode hpc`，只需使用实际部署的凭据和绑定选项。单个数字只是单点观察，不是容量规划：请按预期工作区规模和并发度重复测量。

`scripts/deploy-smoke.sh` 是功能对应的验收手段——它在隔离临时目录中检验上述每种部署形态，任何断言失败都会以非零状态退出；请用它验证行为，并用上述测量进行容量规划。

## 部署冒烟测试 {#deployment-smoke-tests}

`scripts/deploy-smoke.sh` 是上述部署形态的可重复验收套件——每个场景都在隔离临时目录中运行，针对实时服务器断言，并在结束后自行清理：

| 场景 | 验证内容 |
|---|---|
| 1. 个人模式 | 源码构建上的 API + 健康检查 + SPA |
| 2. 独立 Web 二进制 | 发布式二进制可独立提供服务 |
| 3. 子路径挂载 | `--base-path` 下的 API、根路径排除、SPA `<base>` 注入、资源 |
| 4. 平台配置文件 | 端口/base_path 默认值 + `[[clusters]]` 预置 |
| 5. 团队模式 | 无会话返回 401；环境凭据登录 → 会话 → 已认证访问 |
| 6. HPC 模式 | 调度器端点返回结构化状态 |
| 7. 桌面包 | `.app` 自包含提供 SPA（`OXO_APP=…`） |

```bash
# Against the local debug build
scripts/deploy-smoke.sh

# Against a release build / packaged app
OXO_BIN=target/release/oxo-flow \
OXO_APP=target/release/bundle/osx/oxo-flow.app \
scripts/deploy-smoke.sh
```

请在每台部署机器上运行它——任何断言失败都会以非零状态退出，因此它也可作为打包的 CI 门禁。
