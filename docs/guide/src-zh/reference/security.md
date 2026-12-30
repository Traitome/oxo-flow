# 安全模型 {#security-model}

!!! info "中文翻译说明"
    本页由 coding agent 直接依据英文原文逐页翻译；命令、代码、路径和诊断标识符保持不变。如语义存在疑问，请以英文原文为准；欢迎提交术语或译文修正。

    [阅读英文原文](https://oxo-flow-docs.invalid/latest/reference/security/)

oxo-flow 在七层实施纵深防御：命令执行、文件系统访问、凭据保护、Web API 限流、HTTP 安全头、审计轨迹完整性和租户执行隔离。

---

## 第 1 层——防止 Shell 注入 {#layer-1-shell-injection-prevention}

所有 shell 命令在执行前均按阻止和警告模式集合验证。

同层对配置值采取有意划分的信任边界：工作流编写的 `[config]` 默认值是可信作者输入，而 CLI `--arg` / `KEY=VALUE` 覆盖或 API `config_overrides` 提供的值，由共享覆盖验证器在规划任何规则前拒绝 shell 元字符（`$`、反引号、`;`、`|`、`&`、`<`、`>`、`\`、`#`，以及换行和制表符等控制字符）。通配符值所用字符集限制不适用于配置值：空格、撇号、普通引号和其他标点仍有效。接受的值仍按编写方式插值，因此引号和空格可能改变参数边界或被当作 shell 语法；剩余风险是参数边界/通配展开变化，而非任意命令执行。

### 阻止模式（硬错误） {#blocked-patterns-hard-errors}

这些模式会**中止执行**——工作流不会运行：

| 类别 | 阻止的模式 | 错误代码 |
|----------|-----------------|------------|
| 递归删除 | `rm -rf /`、`rm -rf ~`、`rm -rf "$HOME"`、`rm -r /`——以及任何解析到运行工作目录**之外**的 `rm -rf`/`rm -r` 目标 | E011 |
| 文件系统破坏 | `mkfs`、`mkswap`、`dd` 写入 `/dev/sd*` | E011 |
| 权限提升 | `chmod 777 /`、`chmod -R 777` | E011 |
| 块设备写入 | `> /dev/sd*`、`>> /dev/sd*` | E011 |
| 远程代码执行 | `curl/wget ... \| sh/bash/dash` | E011 |
| Fork 炸弹 | `() { :\|:& };:` 模式 | E011 |
| 数据破坏 | `dd if=/dev/zero/random/urandom` | E011 |

递归删除目标在渲染后判断：绝对 `out_dir` 的 `rm -rf {config.out_dir}/...` 在解析路径位于运行工作目录内时**允许**（流水线合理清理自身输出），而根目录、家目录（`~`）、`--no-preserve-root` 形式及工作目录外目标仍为硬错误。静态 lint（[E011](./glossary.md#diagnostic-codes)）仍会标记原始 `rm -rf /` 风格模板。

带引号的操作数会被解析，而非一概拒绝：每个操作数可单独包裹平衡引号（`rm -rf $prefix "$prefix.fa"`——shell 循环中的标准防御写法），检查工作目录内路径前会去除引号。命令替换（`$(...)`、反引号）、不平衡引号，以及跨多个操作数的引号对（`rm -rf "a b" c`）仍因无法解析而失败关闭。

操作数中的变量引用会被解析，而非当作相对路径信任（issue #1682）。`$HOME`/`${HOME}` 引用在执行时展开为几乎从不属于运行工作目录的绝对路径，因此验证器会解析它——命令作用域绑定（`HOME=/data/run/sandbox rm -rf "$HOME"`，按 shell 优先级先于环境）或执行环境的 `HOME`（规则 shell 总是继承它）——并对替换后的路径分类：绑定在工作目录内则通过，其余以 E011 失败。绑定值自身包含展开（`$...`、反引号、`~`）或 `HOME` 未设置时无法证明，同样失败关闭。其他变量保留既有的相对操作数约定（`scratch=$(mktemp -d); rm -rf "$scratch"` 仍然允许）：同一 shell 内赋值的变量在该处展开为工作目录相对路径；既未在命令中绑定也无法从环境解析的名称（envvars/passthrough 提供或拼写错误）仍被允许，但会以指名警告响亮记录——其展开目标从未被验证位于工作目录内。规则 shell 继承真实的 `HOME`（[engine] 环境策略）；shell 安全门是阻断已知危险目标的启发式检查，不是沙箱——存疑时请将破坏性步骤移入脚本文件或显式书写工作目录内路径。

清理豁免进一步扩展到**声明式输出根**（issue #1675）：位于运行工作目录之外的绝对 `[config] out_dir` 是流水线自己的输出树，因此在其下的过期输出清理（`rm -rf {config.out_dir}/multiqc/...` 渲染为绝对路径）会被允许，并以指名目标发出警告。当根解析为 `/` 或家目录时会被拒绝（任一都会破坏上述 `$HOME` 保证），豁免从不覆盖无法解析的操作数，且本地 `run`/`dry-run` 门是唯一的承载方——集群 `submit`/`--profile` 作业脚本保持严格的工作目录外门限。

两种不平衡 trap 形式会修复而非拒绝。单引号惯用法 `trap 'rm -rf "$D"' EXIT` 中，闭合撇号随捕获操作数带入（`"..." ' — five quote characters, odd parity`）。对称双引号形式 `trap "rm -rf $SCRATCH" EXIT` 或 `trap "rm -rf ${SCRATCH}" EXIT` 中，闭合双引号进入最后捕获的操作数标记。恰有一个标记带游离尾引号且另一类引号奇偶性完整时，去除尾引号并正常判断操作数：工作目录内目标通过（如工作目录内的 `trap 'rm -rf "$WORKDIR/interim"' EXIT`），目录外目标以通常错误失败。`$D`、`$SCRATCH` 等裸变量按解析器既有约定仍视为可信相对操作数，因此 `trap "rm -rf '$D'" EXIT` 也修复为相对操作数。其他不平衡形式（同类双尾引号、两类引号均为奇数、引号位于标记中部或任何不可修复形式）仍失败关闭，错误建议会指出游离引号以便修复。

### 警告模式（不阻断） {#warning-patterns-non-blocking}

这些仅产生**警告**但允许执行——规则仍会运行。警告存在是因为此类惯用法也可能随渲染通配符值进入（样本名中固化的 `$()`），因此须核实被标记命令确属有意：

| 模式 | 警告 |
|---------|---------|
| `$(command)` 替换 | 检测到命令替换 |
| 反引号 `` `command` `` | 反引号命令替换 |
| `rm -rf` | 危险的递归删除 |
| `chmod 777` | 过于宽松的 chmod |
| `eval` | 检测到 eval 用法 |
| `curl/wget` 管道到 shell 或 `&& bash` | 检测到远程管道到 shell |

运行时（及 `dry-run` 输出）每条警告例如：

```
Command substitution detected in 'echo $(date)': this shell idiom is allowed
and the rule will run; it is flagged because such content can also ride in on
rendered wildcard values — verify it is intentional
```

相同惯用法的静态 lint 为 [W023](./glossary.md#diagnostic-codes)（每命令聚合一条诊断）。

---

## 第 2 层——路径遍历防护 {#layer-2-path-traversal-protection}

验证输出路径以防止逃逸文件系统：

| 检查 | 行为 | 错误代码 |
|-------|----------|------------|
| 路径含 `..` | 阻止——防止目录遍历 | E009 |
| 工作目录外的绝对路径 | Lint 警告（W017）；运行时若逃逸工作目录则阻止 | W017 |
| 解释器路径 | 仅简单名称或 `/usr/bin`、`/usr/local/bin`、`/opt`、`/home`、`/Users` 下路径 | 解析/验证 + 运行时 |

解释器路径在**两个点**强制执行（`validate_interpreter_path`）：

- **解析/验证时**：`interpreter` 覆盖或任何 `[workflow.interpreter_map]` 值未通过检查，会导致工作流加载/验证失败（`Rule::validate_field_formats` 和 `WorkflowConfig::validate`），因此 `oxo-flow validate` 报告加载期验证错误（格式化器规则验证诊断使用 `E002` 族），工作流在 `validate`、`dry-run` 和 `run` 上拒绝加载——包括被跳过的规则——脚本绝不会悄悄以另一解释器运行。
- **运行时**（纵深防御）：命令构建重新检查覆盖和映射值，规则以验证错误失败，而非回退到自动检测。

---

## 第 3 层——秘密与凭据扫描 {#layer-3-secret-credential-scanning}

`oxo-flow lint` 命令（`format::scan_for_secrets`）检测工作流 TOML 内容中的硬编码凭据，发出 S008 警告；不阻断执行。

`scan_for_secrets` 恰好检测九种模式——命中一种即发出指明它的 S008 警告。四种 token 形状模式为要求凭据主体的锚定正则（裸 `sk-` 前缀不是秘密——`task-list` 不应被标记）；五种单词模式为不区分大小写的子串测试，因此真阳性和部分误报都会保留——请自行审阅被标记行：

### 检测到的秘密模式 {#detected-secret-patterns}

| 模式 | 匹配 | 警告消息 |
|---------|----------|-----------------|
| `AKIA…` | 正则：`\bakia[0-9a-z]{12,}`（不区分大小写） | 可能的 AWS Access Key |
| `sk-…` | 正则：`\bsk-[a-z0-9_-]{8,}` | 可能的 Stripe/OpenAI 秘密密钥 |
| `ghp_…` | 正则：`\bghp_[a-z0-9]{8,}` | 可能的 GitHub 个人访问 token |
| `glpat-…` | 正则：`\bglpat-[a-z0-9_-]{8,}` | 可能的 GitLab 个人访问 token |
| `password` | 子串 | 配置中可能有密码 |
| `secret` | 子串 | 配置中可能有秘密 |
| `api_key` | 子串 | 配置中可能有 API 密钥 |
| `access_token` | 子串 | 配置中可能有访问 token |
| `private_key` | 子串 | 配置中可能有私钥 |

此外，`[config]` 定义中声明 `sensitive = true` 的工作流配置值在所有非执行输出中脱敏——配置日志为 `****`，记录命令、stderr 和计划预览为 `***`（值改经环境路由，不留在命令行），检查点配置快照中为 `sha256:` 摘要。

## 依赖审计 {#dependency-auditing}

CI 通过 `make ci` 针对 `Cargo.lock` 文件运行 `cargo audit`。解释结果时须注意工具差异：

- **`cargo audit` 感知依赖图。** 它针对实际依赖图解析锁文件，因此无 crate 可达的条目不会报告。
- **`osv-scanner`（及类似锁文件扫描器）并非如此。** 它们匹配锁文件文本中的每个条目。有些条目可能为误报：可选依赖因某依赖的*某些*功能组合而记录，但工作流自身功能集从不构建它们。将锁文件命中视为真实漏洞前，用 `cargo tree -i <crate>@<version> --all-features` 验证（目标门控依赖加 `--target all`）。若无路径，条目编译不活跃——不会进入二进制——无需升级。

两项长期接受风险，重大 GUI 栈升级后须重新检查：

- **桌面端 `glib 0.18` / `proc-macro-error 1.0`**（RUSTSEC-2024-0429 及 `proc-macro-error` 未维护公告）：`oxo-flow-desktop` 排除在工作区外，其代码从不直接接触 `glib`——该 crate 经窗口栈的 Linux 专属 `tao 0.37 → gtk 0.18 → glib 0.18` 链进入。修复需重大 `wry`/`tao` 升级（glib 0.20+），这是有意单独排期的迁移。受影响符号从桌面自身代码不可达。
- **桌面端 `toml 0.8.2`**：经 `proc-macro-crate 2.0`（`glib-macros 0.18` 所需）精确固定为 `toml_edit =0.20.2` / `toml_datetime =0.6.3`，迫使旧 `toml` 线进入桌面锁文件。解析路径同上；不升级 GUI 栈无法修复。

---

## 第 4 层——限流 {#layer-4-rate-limiting}

Web 服务器仅对 API 表面实施逐 IP 限流——`/api` 下的路径，包括同样消耗预算并返回 JSON 404 的未知 `/api/...` 路径。SPA 外壳（`/`）、哈希静态资源（`/assets/...`）、静态文件（`/favicon.svg`、`/icons.svg`、徽标）、SPA 深链以及所有其他非 API 路由（例如 `/ga4gh/wes/v1/...`）绝不计入限额，也绝不会收到 429。配置 `--base-path`（例如 `/oxoflow`）时，检查前会剥离挂载前缀，因此 `/oxoflow/api/...` 仍被限流，而 `/oxoflow/` 与 `/oxoflow/assets/...` 不受限制。

| 设置 | 默认值 |
|---------|---------|
| 最大请求数 | 每窗口 100（`OXO_FLOW_RATE_LIMIT_MAX`） |
| 窗口时长 | 60 秒（`OXO_FLOW_RATE_LIMIT_WINDOW_SECS`，上限 86400） |
| 响应 | HTTP 429，结构化错误体（`code: "RATE_LIMITED"`）及 `Retry-After` 头 |

限流在所有部署模式（personal、team、hpc）均启用。这两个开关的无效值或零值会记录警告并回退到默认值。另两项行为：运行提交端点有按身份的独立限流器，其 429 错误体使用 `RUN_RATE_LIMITED`，登录暴力破解防护按账户与来源 IP 键控；`OXO_FLOW_DISABLE_RATE_LIMIT=1` 禁用所有限流器——API 中间件、登录暴力破解防护和运行创建限流器（测试/开发逃生口，如 Playwright e2e——生产勿用）。

## 第 5 层——HTTP 安全头 {#layer-5-http-security-headers}

Web 服务器每个响应均携带基线安全头（`X-Content-Type-Options: nosniff`、`X-Frame-Options: DENY`、`Referrer-Policy: strict-origin-when-cross-origin` 和 Content-Security-Policy）：

```
default-src 'self'; script-src 'self'; style-src 'self' 'unsafe-inline';
img-src 'self' data: blob:; connect-src 'self'
```

脚本只能从打包文件加载——内联 `<script>` 执行被阻止，因此未来 XSS 无法在同一轮读取 `localStorage` 中会话 token。服务器以 `<meta name="oxo-base">` 标签交付子路径挂载前缀（`--base-path`），打包 JS 从 DOM 读取——无内联引导脚本。内联*样式*仍允许，因为策略未设 `style-src-attr`，样式属性（React `style={{…}}`、流水线编辑器运行时注入的 CodeMirror 主题）回退至 `style-src`，其 `'unsafe-inline'` 覆盖它们。精确策略字符串由 `csp_gate` 集成测试固定，对已构建 `static/index.html` 和*实际服务*索引进行内联脚本漂移检查——削弱会使 CI 失败。基线无路由形状漏洞：子路径挂载（`--base-path /oxo-flow`）下，挂载根 SPA 索引（`GET /oxo-flow/`）与嵌套应用经同一中间件，由 `base_path_mount_headers` 集成测试固定。

---

## 第 6 层——审计轨迹完整性 {#layer-6-audit-trail-integrity}

Web 服务器审计轨迹具有防篡改可见性，而非仅设计为追加。每个被审计的状态变更请求在修改前写入 `pending` 审计行，之后 finalized；每次写入还在**同一事务**中向 SHA-256 哈希链（`audit_chain` 加单行 head）追加不可变事件。每个事件链接前驱；head 指明链尾（genesis = seq 0，64 个十六进制零）。追加在后端串行化（SQLite `BEGIN IMMEDIATE`，PostgreSQL 对 head `FOR UPDATE`），因此并发写入下序列不会缺口或重复。这是构造保证（锁即串行点）；PostgreSQL 实测证据仅限单主机——该主机两实例及独立 Linux 网络命名空间产生逐字节相同导出，非对称分区加未提交事务期间崩溃仍留下可验证链。独立物理主机、生产规模、数据库介质损坏和跨主机时钟偏差仍未测量。

两个仅管理员端点暴露此能力：

- `GET /api/audit/chain/export`——确定性 `oxo-flow.audit-chain/v1` 文档（head、事件、完整审计行快照）。
- `GET /api/audit/chain/verify`——事件/行被删除、重排、插入或修改，阶段重复、genesis 错误或链截断时返回 200 和 `ok:false` 发现。

`oxo-flow audit verify <export.json>` 离线重复完整检查，无需数据库或网络（有效退出 0，无效/被篡改退出 2，格式错误退出 4 并带 `AUDIT_EXPORT_INVALID`）。参见 [`audit` 命令参考](../commands/audit.md)。

### 威胁模型——能证明与不能证明什么 {#threat-model-what-it-does-and-does-not-prove}

- **能检测**：意外或部分数据库编辑、简单行删除、重排/插入事件、审计字段被改、表被截断，以及无对应链事件的日志行。可变 `audit_logs` 表与链必须一致才能通过验证。
- **单独不能检测**：拥有整个数据库写权限者重写所有事件和 head 使其自洽——包括删除整条链并将 head 重置为 genesis。哈希链不是签名；无秘密、无外部锚点。持有先前导出的文档（异地归档、附于变更记录）才能暴露此类重写——攻击者无法修改您已持有的副本。
- **不宣称外部公证、法律合规或机密性。** 链记录服务器所写；不能证明事件真实，任何能读数据库的人均可读取。
- **历史行**：首个链事件之前的 `audit_logs` 行不受覆盖（升级不回填），删除用户会级联删除其审计行而链事件仍在——验证器报告 `MISSING_LOG_ROW` 使缩减可见。
- **结构损坏失败关闭，而非发现**：`audit_chain_head` 行缺失或被删使快照无法表示，因此两端点返回 `500 DB_ERROR`（每次受审计写入也失败），而非 200 `ok:false`；无 head 的导出对离线验证器为格式错误输入（退出 4）。
- **可用性**：导出仅管理员可用且大小无界（随审计轨迹增长）；超大导出应视为行政操作，而非逐请求健康检查。

链的备份/恢复指南见[部署模式](../how-to/deploy-modes.md#mode-2-team)。

---

## 第 7 层——租户执行隔离 {#layer-7-tenant-execution-isolation}

工作流规则 shell 由租户编写，除非安装 OS 边界，否则以服务器账户权限运行。因此 Web 生成路径对本地 `oxo-flow` CLI 及其派生的每个规则 shell 叠加可选、失败关闭的控制（issue #1129 及 #1401 残余）：

- **环境白名单（始终开启）**——子环境按引擎规则 shell 策略重建；`DATABASE_URL`、`OXO_FLOW_MASTER_KEY`、AI 提供商密钥、MCP token 和登录密码绝不进入租户编写命令。
- **资源上限（Linux，可选）**——`RLIMIT_DATA` 来自工作流声明内存，`RLIMIT_CPU` / `RLIMIT_NPROC` 来自操作员开关。
- **Landlock 沙箱（Linux 5.13+，可选）**——`OXO_FLOW_WEB_SANDBOX=landlock` 在内核层拒绝 `/proc`、`/sys`、`/etc`、服务器 `$HOME`、工作区根和其他租户工作目录，内核 6.7+ 拒绝 TCP。
- **用户 + PID 命名空间（Linux，可选，本地运行）**——`OXO_FLOW_WEB_ISOLATION=userns` 使 CLI 在私有用户命名空间内以 root 运行（外部为服务器 uid），并在私有 `/proc` 的私有 PID 命名空间中作为 PID 1，因此运行无法看到或向主机/兄弟租户进程发信号；取消拆除整个命名空间（组 SIGTERM 直达命名空间 init；unshare 父进程自身终止时 `--kill-child=SIGTERM` 兜底；init 忽略 SIGTERM 时监督器 SIGKILL 升级为保证路径）。
- **cgroup v2 + 逐运行 uid（Linux，可选，本地运行，原型）**——`OXO_FLOW_WEB_ISOLATION=cgroupv2-uid`（issue #1520 OPT-20，安全审查待定）是命名空间未覆盖维度的另一种组合：服务器（必须以 root 运行）从保留池（`OXO_FLOW_RUN_UID_POOL`）为每运行租用专用数字 uid，将运行限制在自身 cgroup v2（`memory.max` 来自声明内存、`pids.max`、可选 `cpu.max`），并以 `0700` 模式把工作目录交给运行 uid，加工作目录内部 `HOME`/`TMPDIR`。不同真实 uid 意味着租户 A 无法读取租户 B 工作目录或向其进程发信号（内核 uid 检查），每租户有独立逐 uid `RLIMIT_NPROC` 预算，租户内存尖峰在自身 cgroup 内计费并 OOM，其他租户继续运行。通过 util-linux `setpriv` 生成，root `pre_exec` 钩子在首次 exec 前把子进程写入 `cgroup.procs`（子进程不能自迁移——实测 EACCES：内核检查源 cgroup 文件权限）；`OXO_FLOW_CGROUP_SWAP_MAX=0` 提供硬 OOM 语义（否则 swap 会软化 `memory.max`）。拆除时清空 cgroup（`cgroup.kill`）、恢复工作目录并归还 uid。权限契约：可信 root 服务器；边界保护租户彼此，不防服务器。uid 池按服务器进程隔离，服务器崩溃会泄漏运行 cgroup 目录（手动清理；启动清扫暂缓）。

所有模式均**失败关闭**：请求模式无法安装时（内核错误、LSM 拒绝、开关值错误、不支持组合）拒绝生成，而非无隔离运行。模式互斥：Landlock 规则集若允许 `unshare` 的动态 `/proc/<pid>` 映射写入就会重新暴露主机 `/proc`（实测；见 Web API 参考），也无法允许 cgroup 模式的 `cgroup.procs` 写入。残余亦列于该处：单 uid 映射、逐真实 uid `RLIMIT_NPROC`（仅 cgroup+uid 模式分区）、UDP/ICMP、仅命名空间下无文件系统限制、主机前提（非特权 userns；Ubuntu 24.04 需 AppArmor `userns,` 配置；cgroup 模式需 root + `setpriv` + 委派根），以及远程/集群运行在边界之外。

WES 专属残余：任务日志复用 OPT-02 sidecar 读取器，它信任租户可写检查点内记录的绝对工作目录。读取被限制在 `.oxo-flow/rule-logs`（无 `..`、无符号链接父级或终端、精确记录长度），因此重写自身 `checkpoint.json` 的租户只能在此形状内重定向读取。

已强制执行与残余矩阵及对抗测试证据见[创建运行 → 租户隔离](web-api.md#tenant-isolation-and-the-run-sandbox)。

---

## 最佳实践 {#best-practices}

1. **绝不硬编码秘密**——改用环境变量（`{env.VAR}`）。
2. **审阅 shell 命令**——使用 `oxo-flow dry-run --ai` 审计安全问题。
3. **输出留在工作目录**——所有规则输出应位于工作流目录内。
4. **复杂逻辑使用脚本文件**——`script` 字段避免 shell 转义问题。

---

## 智能体驱动使用 {#agent-driven-use}

上述运行时门禁保护**规则 shell**——不约束 AI 智能体自身终端。探测输入、编写工作流和修复失败的智能体需要[智能体安全与工作区纪律](../how-to/agent-safety.md)中的操作契约：输入只读、修改前快照、项目内单一临时树、仅追加操作日志，以及 `[engine] protected_data_trees` 作为漂移兜底。规范智能体技能（[SKILL.md](../SKILL.md)）嵌入相同规则，随技能加载。

---

## 另请参见 {#see-also}

- [工作流格式](./workflow-format.md)——规则字段参考
- [AI CLI](./ai-cli.md)——AI 驱动的工作流分析
- [智能体安全与工作区纪律](../how-to/agent-safety.md)——AI 智能体操作契约
- [Audit 命令](../commands/audit.md)——哈希链审计导出的离线验证
- [故障排除](../how-to/troubleshooting.md)——常见问题
